//! Expression-level checks using balanced token ranges.
use super::{
    rules::{Checks, Rule::*, RULES},
    scan::{File, Kind},
};

/// For nondecimal literals every set bit outside the significand is lost.
/// Decimal literals are compared at the precision written by the author.
pub(super) fn loses_precision(raw: &str) -> bool {
    if raw.ends_with('n') || raw.len() < 16 && !raw.contains(['e', 'E']) {
        return false;
    }
    let normalized = raw.replace('_', "");
    let s = normalized.as_str();
    let (radix, skip) = if s.starts_with('0') {
        match s.as_bytes().get(1) {
            Some(b'x' | b'X') => (16u32, 2),
            Some(b'o' | b'O') => (8, 2),
            Some(b'b' | b'B') => (2, 2),
            _ if s.bytes().all(|b| matches!(b, b'0'..=b'7')) => (8, 1),
            _ => (10, 0),
        }
    } else {
        (10, 0)
    };
    if radix != 10 {
        let width = radix.ilog2() as usize;
        let mut bits = 0;
        let mut zeros = 0;
        for c in s[skip..].chars() {
            let Some(d) = c.to_digit(radix) else {
                return false;
            };
            if bits == 0 && d == 0 {
                continue;
            }
            bits += if bits == 0 {
                d.ilog2() as usize + 1
            } else {
                width
            };
            zeros = if d == 0 {
                zeros + width
            } else {
                d.trailing_zeros() as usize
            };
        }
        return bits > 1024 || bits - zeros > 53;
    }
    let Ok(value) = s.parse::<f64>() else {
        return false;
    };
    if !value.is_finite() {
        return true;
    }
    let coeff = s.split(['e', 'E']).next().unwrap();
    let digits = coeff.replace('.', "");
    let digits = digits.trim_start_matches('0');
    if digits.is_empty() {
        return false;
    }
    if value == 0.0 {
        return true;
    }
    let sig = if coeff.contains('.') && !coeff.ends_with('.') {
        digits
    } else {
        digits.trim_end_matches('0')
    };
    if sig.len() > 100 {
        return true;
    }
    let stored = format!("{:.*e}", sig.len() - 1, value);
    !stored
        .split('e')
        .next()
        .unwrap()
        .bytes()
        .filter(|&b| b != b'.')
        .eq(sig.bytes())
}

fn property_pattern(f: &File<'_>, mut open: usize) -> bool {
    while open < f.t.len() && f.at(open) == "{" {
        let parent = f.t[open].parent as usize;
        if matches!(f.prev(open), "const" | "var" | "let")
            || matches!(f.at(f.after(open)), "=" | "of" | "in")
        {
            return true;
        }
        if f.at(parent) == "("
            && matches!(f.at(f.after(parent)), "=>" | "{")
            && !matches!(f.prev(parent), "if" | "switch" | "while" | "with")
        {
            return true;
        }
        if f.prev(open) != ":" {
            break;
        }
        open = parent;
    }
    false
}

impl Checks<'_, '_> {
    pub(super) fn redundant_name(&mut self, i: usize) {
        let f = self.f;
        let brace = f.t[i].parent as usize;
        if i == 0 || f.at(brace) != "{" || !f.name(i + 1) {
            return;
        }
        let left = f.prev(i);
        let right = f.at(i + 1);
        if left.trim_matches(['\'', '"']) != right {
            return;
        }
        let separator = f.at(i);
        let (span, edit) = if separator == "as" {
            if !matches!(f.at(i + 2), "}" | ",") {
                return;
            }
            let export = matches!(f.prev(brace), "export")
                || f.prev(brace) == "type" && f.at(brace.wrapping_sub(2)) == "export";
            let import = matches!(f.prev(brace), "import" | ",")
                || f.prev(brace) == "type" && f.at(brace.wrapping_sub(2)) == "import";
            if !import && !export
                || export && self.opts.native.ignore_export
                || import && self.opts.native.ignore_import
            {
                return;
            }
            let span = if export {
                f.t[i - 1].range()
            } else {
                f.t[i + 1].range()
            };
            (
                span,
                if left == right {
                    f.t[i - 1].end..f.t[i + 1].end
                } else {
                    f.t[i - 1].start..f.t[i + 1].start
                },
            )
        } else {
            if self.opts.native.ignore_destructuring
                || !property_pattern(f, brace)
                || !matches!(f.at(i + 2), "=" | "," | "}")
            {
                return;
            }
            let end = f.until(i + 2, f.t[brace].pair, &[","]);
            (f.span(i - 1, end), f.t[i - 1].start..f.t[i + 1].start)
        };
        let without_comment = !f.src[edit.clone()].contains('/');
        self.emit(
            RedundantRename,
            span,
            RULES[RedundantRename as usize].3,
            without_comment.then_some((edit, "")),
        )
    }

    pub(super) fn debugger(&mut self, i: usize) {
        let f = self.f;
        let span = f.span(i, i + 1 + usize::from(f.at(i + 1) == ";"));
        let replacement = if matches!(f.prev(i), ")" | "else" | "do" | ":") {
            "{}"
        } else {
            ""
        };
        self.emit(
            Debugger,
            span.clone(),
            RULES[Debugger as usize].3,
            self.opts.suggest.then_some((span, replacement)),
        )
    }

    pub(super) fn console(&mut self, i: usize) {
        if self.level(Console) == 0 {
            return;
        }
        let f = self.f;
        let k = i + 1 + usize::from(f.at(i + 1) == "?.");
        let (method, end) = if f.at(k) == "[" {
            (f.at(k + 1).trim_matches(['\'', '"', '`']), f.after(k))
        } else if f.at(k) == "." || k == i + 2 && f.name(k) {
            (f.at(i + 2), i + 3)
        } else {
            return;
        };
        if self.opts.native.console_allow.iter().any(|a| a == method) {
            return;
        }
        let fix = if self.opts.suggest
            && f.at(end) == "("
            && matches!(f.prev(i), "" | ";" | "{" | "}")
            && matches!(f.at(f.after(end)), ";" | "" | "}")
        {
            let close = f.after(end);
            Some((f.span(i, close + usize::from(f.at(close) == ";")), ""))
        } else {
            None
        };
        self.emit(Console, f.span(i, end), RULES[Console as usize].3, fix)
    }

    pub(super) fn equal_operator(&mut self, i: usize) {
        if self.level(Eq) == 0 {
            return;
        }
        let f = self.f;
        let op = f.at(i);
        let l = f.prev(i);
        let r = f.at(i + 1);
        let null = l == "null" || r == "null";
        let cfg = &self.opts.native;
        if null && cfg.null_eq == "ignore" {
            return;
        }
        let strict = !(null && cfg.null_eq == "never");
        if strict == (op.len() == 3) {
            return;
        }
        let same = f.t[i - 1].kind == f.t[i + 1].kind
            && matches!(f.t[i - 1].kind, Kind::String | Kind::Number)
            || matches!(l, "true" | "false") && matches!(r, "true" | "false");
        let safe = f.at(i.wrapping_sub(2)) == "typeof" || r == "typeof" || same;
        if cfg.smart_eq && (safe || null) {
            return;
        }
        let want = match (strict, op.starts_with('!')) {
            (true, true) => "!==",
            (true, false) => "===",
            (false, true) => "!=",
            _ => "==",
        };
        let span = f.t[i].range();
        self.emit(
            Eq,
            span.clone(),
            format!("Expected {want} and instead saw {op}"),
            (self.opts.dangerous || safe).then_some((span, want)),
        )
    }
}
