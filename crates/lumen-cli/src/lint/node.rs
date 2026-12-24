//! Node rules use the same lexical index as no-unused-vars, including
//! parameters and declarations that shadow a built-in later in the file.
use super::{
    rules::{Checks, Rule::*, RULES},
    scan::{File, Kind},
    scope::Index,
};

impl<'a> File<'a> {
    /// Statically named access after an object, and the next token.
    pub(super) fn member(&self, mut i: usize) -> Option<(&'a str, usize)> {
        if self.at(i) == "?." && self.at(i + 1) == "[" {
            i += 1
        }
        match self.at(i) {
            "." | "?." if self.name(i + 1) => Some((self.at(i + 1), i + 2)),
            "[" if self.at(i + 2) == "]"
                && matches!(self.t[i + 1].kind, Kind::String | Kind::Text) =>
            {
                Some((self.at(i + 1).trim_matches(['\'', '"', '`']), i + 3))
            }
            _ => None,
        }
    }

    /// Walk left over member accesses and calls, skipping argument lists.
    pub(super) fn chain_start(&self, mut i: usize) -> usize {
        loop {
            if matches!(self.at(i), ")" | "]") {
                i = self.t[i].pair;
                if self.prev(i) == "?." {
                    i -= 1
                }
                if i > 0
                    && (self.name(i - 1)
                        && !matches!(
                            self.prev(i),
                            "return" | "throw" | "await" | "void" | "yield" | "new"
                        )
                        || matches!(self.prev(i), ")" | "]"))
                {
                    i -= 1;
                    continue;
                }
            }
            if i >= 2 && matches!(self.prev(i), "." | "?.") {
                i -= 2
            } else {
                return i;
            }
        }
    }
    pub(super) fn chain_end(&self, i: usize) -> usize {
        let mut j = self.after(i);
        loop {
            if let Some((_, end)) = self.member(j) {
                j = end
            } else if matches!(self.at(j), "(" | "[") {
                j = self.after(j)
            } else if self.at(j) == "?." && matches!(self.at(j + 1), "(" | "[") {
                j = self.after(j + 1)
            } else if self.ts && self.at(j) == "!" && !self.newline(j) {
                j += 1
            } else {
                return j;
            }
        }
    }
}

pub(super) fn property_display(s: &str) -> String {
    let mut name = String::new();
    let mut rest = s;
    while let Some((before, after)) = rest.split_once("\\u") {
        name.push_str(before);
        if let Some(v) = after.get(..4).and_then(|v| u16::from_str_radix(v, 16).ok()) {
            if let Some(c) = char::from_u32(v.into()) {
                name.push(c)
            } else {
                name.push_str(&format!("\\u{v:04x}"))
            }
            rest = &after[4..]
        } else {
            name.push_str("\\u");
            rest = after
        }
    }
    name.push_str(rest);
    name
}

fn separator(s: &str) -> bool {
    s.starts_with('/') || s.starts_with("\\\\") || s.starts_with("\\/")
}

fn require_group(name: &str) -> u8 {
    if name.starts_with("./") || name.starts_with("../") || name.starts_with('/') {
        return 1;
    }
    if name.starts_with("_http_")
        || name.starts_with("_stream_")
        || name.starts_with("_tls_")
        || matches!(
            name,
            "assert"
                | "async_hooks"
                | "buffer"
                | "child_process"
                | "cluster"
                | "console"
                | "constants"
                | "crypto"
                | "dgram"
                | "dns"
                | "domain"
                | "events"
                | "fs"
                | "http"
                | "http2"
                | "https"
                | "inspector"
                | "module"
                | "net"
                | "os"
                | "path"
                | "perf_hooks"
                | "process"
                | "punycode"
                | "querystring"
                | "readline"
                | "repl"
                | "stream"
                | "string_decoder"
                | "sys"
                | "timers"
                | "tls"
                | "trace_events"
                | "tty"
                | "url"
                | "util"
                | "v8"
                | "vm"
                | "worker_threads"
                | "zlib"
        )
    {
        2
    } else {
        4
    }
}

impl Checks<'_, '_> {
    pub(super) fn node_checks(&mut self, ix: &Index<'_>) {
        let f = self.f;
        let cfg = &self.opts.native;
        for (i, t) in f.t.iter().enumerate() {
            let name = f.at(i);
            let next = f.at(i + 1);
            if name == "(" && i > 0 {
                if self.level(SyncMethod) > 0 {
                    self.sync_call(ix, i)
                }
                if self.level(CallbackReturn) > 0 {
                    self.callback_return(ix, i)
                }
            }
            if f.property(i) {
                continue;
            }
            match name {
                "require" if f.prev(i) == "new" && !matches!(next, "." | "[") => self.warn(
                    NewRequire,
                    f.span(i - 1, if next == "(" { f.after(i + 1) } else { i + 1 }),
                ),
                "require" if next == "(" && ix.global(i, name) => {
                    if t.parent != u32::MAX
                        || matches!(
                            f.prev(i),
                            "=>" | ")" | "&&" | "||" | "??" | "!" | "await" | "void" | "else"
                        )
                        || ix.function_end(i).is_some()
                    {
                        self.warn(GlobalRequire, f.span(i, f.after(i + 1)))
                    }
                }
                "var" | "const" | "let" if self.level(MixedRequires) > 0 => self.mixed_requires(i),
                "process" if ix.global(i, name) => {
                    if let Some(("env", j)) = f.member(i + 1) {
                        if !f
                            .member(j)
                            .is_some_and(|(key, _)| cfg.allowed_env.iter().any(|a| a == key))
                        {
                            self.warn(ProcessEnv, f.span(i, j))
                        }
                    }
                }
                "exports" if ix.global(i, name) && cfg.globals.get(name) != Some(&false) => {
                    let assignment = matches!(
                        next,
                        "=" | "+="
                            | "-="
                            | "||="
                            | "&&="
                            | "??="
                            | "*="
                            | "/="
                            | "%="
                            | "&="
                            | "|="
                            | "^="
                    );
                    let batch = assignment
                        && (i >= 4
                            && f.prev(i) == "="
                            && f.at(i - 4) == "module"
                            && f.member(i - 3) == Some(("exports", i - 1))
                            && ix.global(i - 4, "module")
                            || f.at(i + 2) == "module"
                                && ix.global(i + 2, "module")
                                && f.member(i + 3)
                                    .is_some_and(|(key, j)| key == "exports" && f.at(j) == "="));
                    if assignment && !batch {
                        self.emit(
                            ExportsAssign,
                            t.range(),
                            RULES[ExportsAssign as usize].3,
                            Some((t.range(), "module.exports")),
                        )
                    }
                    if !batch || !cfg.batch_assign {
                        if !cfg.exports_short {
                            self.one(ExportsStyle, i)
                        } else if assignment {
                            self.emit(
                                ExportsStyle,
                                t.range(),
                                "Unexpected assignment to `exports`.",
                                None,
                            )
                        }
                    }
                }
                "module"
                    if cfg.exports_short
                        && ix.global(i, name)
                        && cfg.globals.get(name) != Some(&false) =>
                {
                    let mut first = i;
                    let mut after = i + 1;
                    if f.prev(i) == "(" && (f.at(i + 1) == ")" || f.ts && f.at(i + 1) == "as") {
                        first = i - 1;
                        after = f.after(first);
                    }
                    if let Some(("exports", j)) = f.member(after) {
                        if !(cfg.batch_assign
                            && f.at(j) == "="
                            && (f.at(j + 1) == "exports" && f.at(j + 2) == "="
                                || f.prev(i) == "=" && f.at(i.wrapping_sub(2)) == "exports"))
                        {
                            self.emit(
                                ExportsStyle,
                                f.span(first, j),
                                "Unexpected access to `module.exports`.",
                                None,
                            )
                        }
                    }
                }
                "__dirname" | "__filename" if ix.global(i, name) => self.path_concat(i),
                "await"
                    if !(cfg.ignore_bin && f.src.starts_with("#!"))
                        && ix.function_end(i).is_none() =>
                {
                    let (start, end) = if f.prev(i) == "for" && next == "(" {
                        let body = f.after(i + 1);
                        (
                            i - 1,
                            if f.at(body) == "{" {
                                f.after(body)
                            } else {
                                f.until(body, f.t.len(), &[";", "}"]) + 1
                            },
                        )
                    } else if next == "using" {
                        let j = f.until(i + 2, f.t.len(), &[";", "}"]);
                        (i, j + usize::from(f.at(j) == ";"))
                    } else {
                        (i, f.chain_end(i + 1))
                    };
                    self.warn(TopAwait, f.span(start, end))
                }
                _ => {}
            }
        }
    }
    fn sync_call(&mut self, ix: &Index<'_>, open: usize) {
        let f = self.f;
        let cfg = &self.opts.native;
        let mut k = open - 1;
        if f.at(k) == "?." && k > 0 {
            k -= 1
        }
        if !(f.name(k) || f.at(k) == "]") {
            return;
        }
        let mut name = None;
        let mut start = k;
        loop {
            let property = if f.at(k) == "]" {
                let left = f.t[k].pair;
                let key =
                    if k == left + 2 && matches!(f.t[left + 1].kind, Kind::String | Kind::Text) {
                        f.at(left + 1).trim_matches(['\'', '"', '`'])
                    } else {
                        ""
                    };
                k = left;
                key
            } else {
                f.at(k)
            };
            if name.is_none() && property.ends_with("Sync") {
                name = Some(property)
            }
            if f.at(k) == "[" && k > 0 {
                k -= 1
            } else if k >= 2 && matches!(f.prev(k), "." | "?.") {
                k -= 2
            } else {
                break;
            }
        }
        let Some(name) = name else { return };
        if cfg.ignored_sync.iter().any(|v| v == name)
            || cfg.root_sync && ix.function_end(open).is_none()
        {
            return;
        }
        start = f.chain_start(start);
        if matches!(f.prev(start), "new" | "function") || f.at(f.after(open)) == "{" {
            return;
        }
        self.emit(
            SyncMethod,
            f.span(start, f.after(open)),
            format!("Unexpected sync method: '{}'.", property_display(name)),
            None,
        )
    }
    fn callback_return(&mut self, ix: &Index<'_>, open: usize) {
        let f = self.f;
        if !f.name(open - 1) {
            return;
        }
        let start = f.chain_start(open - 1);
        let callee = &f.src[f.span(start, open)];
        if callee.contains('(') {
            return;
        }
        if !self.opts.native.callbacks.as_ref().map_or_else(
            || matches!(callee, "cb" | "next" | "callback"),
            |names| names.iter().any(|s| s == callee),
        ) {
            return;
        }
        let Some(end) = ix.function_end(open) else {
            return;
        };
        let close = f.after(open);
        if f.at(close) == "{" {
            return;
        }
        let mut block = f.t[start].parent as usize;
        while block < f.t.len() && f.at(block) != "{" {
            block = f.t[block].parent as usize
        }
        if block >= f.t.len() || f.t[block].pair > end {
            return;
        }
        let mut p = start;
        while p > block + 1 && !matches!(f.prev(p), ";" | "{" | "}") {
            if matches!(f.prev(p), "return" | "=>") {
                return;
            }
            p = f.t[p - 1].pair.min(p - 1)
        }
        let mut j = close;
        while f.at(j) == ")" && f.t[j].pair < start {
            j += 1
        }
        j += usize::from(f.at(j) == ";");
        let block_end = f.t[block].pair;
        if matches!(f.prev(start), ";" | "{" | "}" | "&&" | "||" | "??" | "(")
            && (j == end
                || f.at(j) == "return" && f.until(j + 1, block_end, &[";"]) + 1 >= block_end)
        {
            return;
        }
        self.warn(CallbackReturn, f.span(start, close))
    }
    fn path_concat(&mut self, i: usize) {
        let f = self.f;
        if f.at(i + 1) == "+" && i + 2 < f.t.len() {
            let rhs = f.at(i + 2);
            if rhs == "(" {
                let end = f.t[i + 2].pair;
                if (i + 3..end).any(|k| {
                    matches!(f.prev(k), "(" | "?" | ":" | "||" | "&&" | "??" | "," | "=")
                        && (matches!(f.t[k].kind, Kind::String | Kind::Text)
                            && f.at(k).get(1..).is_some_and(separator)
                            || f.at(k) == "path"
                                && f.member(k + 1).is_some_and(|(n, _)| n == "sep"))
                }) {
                    self.warn(PathConcat, f.span(i, end + 1))
                }
            } else if matches!(f.t[i + 2].kind, Kind::String | Kind::Text)
                && rhs.get(1..).is_some_and(separator)
            {
                self.warn(PathConcat, f.span(i, i + 3))
            } else if rhs == "path" && f.member(i + 3).is_some_and(|(n, _)| n == "sep") {
                self.warn(PathConcat, f.span(i, i + 5))
            }
        } else if i >= 2 && f.prev(i) == "{" && f.at(i - 2).ends_with('$') && f.at(i + 1) == "}" {
            let part = f.at(i + 2);
            if separator(part)
                || part == "$"
                    && f.at(i + 4) == "path"
                    && f.member(i + 5).is_some_and(|(n, _)| n == "sep")
            {
                let mut start = i - 2;
                let mut end = i + 2;
                while start > 0 && !f.at(start).starts_with('`') && f.at(start - 1) == "}" {
                    start = f.t[start - 1].pair.saturating_sub(1)
                }
                while f.at(end).ends_with('$') && f.at(end + 1) == "{" {
                    end = f.after(end + 1)
                }
                self.warn(PathConcat, f.span(start, end + 1))
            }
        }
    }
    fn mixed_requires(&mut self, i: usize) {
        let f = self.f;
        let mut k = i + 1;
        let mut groups = 0u8;
        let mut other = false;
        loop {
            let end = f.until(k, f.t.len(), &[",", ";", ")", "}"]);
            let init = f.until(k, end, &["="]) + 1;
            if init < end && f.at(init) == "require" && f.at(init + 1) == "(" {
                let mut j = f.after(init + 1);
                if self.opts.native.allow_call {
                    while f.at(j) == "(" {
                        j = f.after(j)
                    }
                }
                while let Some((_, next)) = f.member(j) {
                    j = next
                }
                if j == end {
                    groups |= if f.t[init + 2].kind == Kind::String {
                        require_group(f.at(init + 2).trim_matches(['\'', '"']))
                    } else {
                        8
                    };
                } else {
                    other = true
                }
            } else {
                other = true
            }
            if f.at(end) != "," {
                let span = f.span(i, end + usize::from(f.at(end) == ";"));
                if other && groups != 0 {
                    self.warn(MixedRequires, span)
                } else if self.opts.native.grouping && groups.count_ones() > 1 {
                    self.emit(
                        MixedRequires,
                        span,
                        "Do not mix core, module, file and computed requires.",
                        None,
                    )
                }
                break;
            }
            k = end + 1;
        }
    }
}
