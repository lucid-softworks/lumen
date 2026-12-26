//! Object expression checks share a single walk over each property list.
use super::{
    rules::{Checks, Rule::Shorthand},
    scan::{File, Kind},
    Result,
};
use std::ops::Range;

fn object(f: &File<'_>, open: usize) -> bool {
    let next = f.at(f.after(open));
    if matches!(next, "=" | "of" | "in" | "from" | "=>") {
        return false;
    }
    let parent = f.t[open].parent as usize;
    if f.at(parent) == "(" {
        let after = f.after(parent);
        if matches!(f.at(after), "=>" | "{") || matches!(f.prev(parent), "function" | "catch") {
            return false;
        }
    }
    if f.at(parent) == "{"
        && matches!(
            f.prev(parent),
            "const" | "let" | "var" | "import" | "export"
        )
    {
        return false;
    }
    matches!(
        f.prev(open),
        "=" | "("
            | ","
            | "return"
            | "["
            | ":"
            | "?"
            | "yield"
            | "default"
            | "||"
            | "&&"
            | "??"
            | "..."
            | "!"
            | "void"
    )
}

fn uses_super(f: &File<'_>, mut j: usize, end: usize) -> bool {
    while j < end {
        if f.at(j) == "super" && !f.property(j) {
            return true;
        }
        if f.at(j) == "class" && !f.property(j) {
            let block = f.until(j + 1, end, &["{"]);
            if (j..block).any(|k| f.at(k) == "super") {
                return true;
            }
            j = f.after(block);
        } else if f.at(j) == "("
            && f.at(f.after(j)) == "{"
            && f.name(j.wrapping_sub(1))
            && !matches!(
                f.prev(j),
                "if" | "for" | "while" | "switch" | "catch" | "with"
            )
        {
            j = f.after(f.after(j))
        } else {
            j += 1
        }
    }
    false
}
fn lexical(f: &File<'_>, start: usize, end: usize) -> bool {
    let mut j = start;
    while j < end {
        if matches!(f.at(j), "function" | "class") {
            let block = f.until(j + 1, end, &["{"]);
            j = f.after(block);
            continue;
        }
        if matches!(f.at(j), "arguments" | "this" | "super") && !f.property(j)
            || f.at(j) == "new" && f.at(j + 1) == "."
        {
            return true;
        }
        j += 1;
    }
    false
}

impl Checks<'_, '_> {
    pub(super) fn check_objects(&mut self) -> Result<()> {
        let f = self.f;
        let o = &self.opts.native.shorthand;
        let ignore = o
            .ignore
            .as_deref()
            .map(lumen_host::TextPattern::new)
            .transpose()?;
        for (open, t) in f.t.iter().enumerate() {
            if f.at(open) != "{" || !object(f, open) {
                continue;
            }
            let mut short = 0;
            let mut long = 0;
            let mut redundant = true;
            let mut next = open + 1;
            while next < t.pair {
                let i = next;
                let mut end = f.until(i, t.pair, &[","]);
                if f.ts
                    && f.at(end) == ","
                    && f.at(end + 1) == ">"
                    && f.at(end + 2) == "("
                    && f.at(end.wrapping_sub(2)) == "<"
                {
                    end = f.until(end + 2, t.pair, &[","])
                }
                next = end + 1;
                if i == end || f.at(i) == "..." {
                    continue;
                }
                let mut key = i;
                if matches!(f.at(i), "get" | "set")
                    && i + 1 < end
                    && !matches!(f.at(i + 1), "(" | ":")
                {
                    continue;
                }
                let async_fn =
                    f.at(i) == "async" && i + 1 < end && !matches!(f.at(i + 1), "(" | ":");
                key += usize::from(async_fn);
                let generator = f.at(key) == "*";
                key += usize::from(generator);
                if key >= end {
                    continue;
                }
                let after = f.after(key);
                let computed = f.at(key) == "[";
                let quoted = f.t[key].kind == Kind::String
                    || computed && after == key + 3 && f.t[key + 1].kind == Kind::String;
                let raw = &f.src[f.span(key, after)];
                let name = if computed && after == key + 3 {
                    f.at(key + 1)
                } else {
                    raw
                }
                .trim_matches(['\'', '"']);
                let proto = name == "__proto__" && !computed;
                let property = f.span(i, end);
                if after == end && f.name(key) {
                    short += 1;
                    if o.mode == "never" && !proto {
                        self.shorthand_edit(
                            property.clone(),
                            "Expected longform property syntax.",
                            property,
                            format!("{raw}: {raw}"),
                        )
                    }
                    continue;
                }
                if f.at(after) == "(" && f.at(f.after(after)) == "{" {
                    short += 1;
                    if !proto
                        && (o.mode == "never" || o.avoid_quotes && quoted)
                        && !uses_super(f, after + 1, end)
                    {
                        let message = if o.mode == "never" {
                            "Expected longform method syntax."
                        } else {
                            "Expected longform method syntax for string literal keys."
                        };
                        let prefix = if async_fn { "async " } else { "" };
                        let star = if generator { "*" } else { "" };
                        self.shorthand_edit(
                            property,
                            message,
                            f.span(i, after),
                            format!("{raw}: {prefix}function{star}"),
                        )
                    }
                    continue;
                }
                if f.at(after) != ":" || after + 1 >= end {
                    continue;
                }
                long += 1;
                let mut start = after + 1;
                let mut stop = end;
                while f.at(start) == "(" && f.after(start) == stop {
                    start += 1;
                    stop -= 1
                }
                if start >= stop {
                    redundant = false;
                    continue;
                }
                let same = f.name(start) && start + 1 == stop && f.at(start) == name;
                let async_fn =
                    f.at(start) == "async" && start + 1 < stop && f.at(start + 1) != "=>";
                let fun = start + usize::from(async_fn);
                let generator = f.at(fun + 1) == "*";
                let params = fun + 1 + usize::from(generator);
                let anonymous = f.at(fun) == "function" && matches!(f.at(params), "(" | "<");
                redundant &= !proto && (!computed && same || anonymous) && start == after + 1;
                if proto || quoted && o.avoid_quotes {
                    continue;
                }
                if same && !computed && matches!(o.mode.as_str(), "" | "always" | "properties") {
                    let text = &f.src[property.clone()];
                    if !text.contains("/**") || !text.contains("@type") {
                        self.shorthand_edit(
                            property.clone(),
                            "Expected property shorthand.",
                            property,
                            name.into(),
                        );
                    }
                    continue;
                }
                if !matches!(o.mode.as_str(), "" | "always" | "methods")
                    || (!anonymous && !o.arrows)
                {
                    continue;
                }
                if o.ignore_constructors
                    && f.name(key)
                    && name
                        .chars()
                        .find(|c| !matches!(c, '_' | '$' | '0'..='9'))
                        .is_some_and(char::is_uppercase)
                {
                    continue;
                }
                if let Some(re) = &ignore {
                    if (!computed || quoted) && re.is_match(name)? {
                        continue;
                    }
                }
                let prefix = if async_fn { "async " } else { "" };
                let edit = if anonymous {
                    let star = if generator { "*" } else { "" };
                    let tail = &f.src[f.t[params - 1].end..f.t[stop - 1].end];
                    format!("{prefix}{star}{raw}{tail}")
                } else {
                    let arrow = f.until(fun, stop, &["=>"]);
                    if arrow == fun
                        || arrow + 1 >= stop
                        || f.at(arrow + 1) != "{"
                        || f.after(arrow + 1) != stop
                        || lexical(f, fun, stop)
                    {
                        continue;
                    }
                    let args = &f.src[f.span(fun, arrow)];
                    let tail = &f.src[f.t[arrow].end..f.t[stop - 1].end];
                    if f.name(fun) && arrow == fun + 1 {
                        format!("{prefix}{raw}({args}){tail}")
                    } else {
                        format!("{prefix}{raw}{args}{tail}")
                    }
                };
                self.shorthand_edit(
                    f.span(start, stop),
                    "Expected method shorthand.",
                    property,
                    edit,
                )
            }
            if long > 0 && matches!(o.mode.as_str(), "consistent" | "consistent-as-needed") {
                let message = if short > 0 {
                    "Unexpected mix of shorthand and non-shorthand properties."
                } else if redundant && o.mode == "consistent-as-needed" {
                    "Expected shorthand for all properties."
                } else {
                    continue;
                };
                self.emit(Shorthand, f.span(open, t.pair + 1), message, None)
            }
        }
        Ok(())
    }
    fn shorthand_edit(
        &mut self,
        span: Range<usize>,
        message: &'static str,
        edit: Range<usize>,
        text: String,
    ) {
        let idx = self.out.len();
        self.emit(Shorthand, span, message, None);
        if self.opts.fix
            && self.out.len() > idx
            && !self.f.comments.iter().any(|c| {
                c.start < edit.end && c.end > edit.start && !text.contains(&self.f.src[c.clone()])
            })
        {
            self.out[idx].fix = Some((edit, text))
        }
    }
}
