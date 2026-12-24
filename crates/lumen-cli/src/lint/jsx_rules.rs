//! Optional JSX performance checks and Next.js file conventions.
use super::{
    rules::{Checks, Rule, Rule::*, RULES},
    scan::{File, Kind},
    scope::Index,
};
use std::ops::Range;

fn opening_end(f: &File<'_>, i: usize) -> usize {
    let mut j = i + 1;
    while j < f.t.len() && !(f.t[j].kind == Kind::Text && f.at(j) == ">") {
        j = f.after(j)
    }
    j.min(f.t.len() - 1)
}
fn attr(f: &File<'_>, tag: usize, end: usize, key: &str) -> Option<usize> {
    let mut i = tag + 1;
    while i < end {
        if f.t[i].kind == Kind::Tag && f.at(i) == key {
            return Some(i);
        }
        i = f.after(i)
    }
    None
}
fn value<'a>(f: &File<'a>, id: Option<usize>) -> Option<&'a str> {
    let i = id?;
    if f.at(i + 1) != "=" || f.t.get(i + 2)?.kind != Kind::String {
        return None;
    }
    Some(f.at(i + 2).trim_matches(['\'', '"']))
}
fn query<'a>(url: &'a str, key: &str) -> Option<&'a str> {
    url.split_once('?')?
        .1
        .split('&')
        .filter_map(|s| s.split_once('='))
        .find(|(k, _)| *k == key)
        .map(|(_, v)| v)
}
fn one_edit(a: &str, b: &str) -> bool {
    if a == b || a.len().abs_diff(b.len()) > 1 || !a.is_ascii() {
        return false;
    }
    let common = a.bytes().zip(b.bytes()).take_while(|(l, r)| l == r).count();
    let (x, y) = (&a[common..], &b[common..]);
    match x.len().cmp(&y.len()) {
        std::cmp::Ordering::Equal => x[1..] == y[1..],
        std::cmp::Ordering::Less => *x == y[1..],
        std::cmp::Ordering::Greater => x[1..] == *y,
    }
}

fn prop_expression(
    f: &File<'_>,
    mut a: usize,
    mut b: usize,
    rule: Rule,
    depth: usize,
) -> Option<Range<usize>> {
    if depth > 64 {
        return None;
    }
    while a < b && f.at(a) == "(" && f.after(a) == b {
        a += 1;
        b -= 1
    }
    if a >= b {
        return None;
    }
    if f.at(a) == "<" && f.t[a].kind == Kind::Text {
        return (rule == PropJsx && f.at(a + 1) != ">").then(|| f.span(a, b));
    }
    let mut k = a;
    let mut branch = None;
    while k < b {
        match f.at(k) {
            "as" | "satisfies" if f.ts => {
                b = k;
                break;
            }
            "=>" if k > a => break,
            "?" => {
                let colon = f.until(k + 1, b, &[":"]);
                return prop_expression(f, k + 1, colon, rule, depth + 1)
                    .or_else(|| prop_expression(f, colon + 1, b, rule, depth + 1));
            }
            "&&" | "||" | "??" => {
                branch.get_or_insert(k);
            }
            _ => {}
        }
        k = f.after(k);
    }
    if let Some(op) = branch {
        return prop_expression(f, a, op, rule, depth + 1)
            .or_else(|| prop_expression(f, op + 1, b, rule, depth + 1));
    }
    if a >= b {
        return None;
    }
    let head = a + usize::from(matches!(f.at(a), "new" | "async"));
    let s = f.at(head);
    let call = if f.prev(b) == ")" {
        Some(f.t[b - 1].pair)
    } else {
        None
    };
    let constructor =
        |name| s == name && (call == Some(head + 1) || head + 1 == b && f.at(a) == "new");
    let ok = match rule {
        PropFunc => {
            s == "function"
                || f.at(f.after(head)) == "=>"
                || constructor("Function")
                || call
                    .is_some_and(|open| f.prev(open) == "bind" && f.at(open.wrapping_sub(2)) == ".")
        }
        PropObject => {
            s == "{" && f.after(head) == b
                || constructor("Object")
                || s == "Object"
                    && f.at(head + 1) == "."
                    && matches!(f.at(head + 2), "assign" | "create")
                    && call == Some(head + 3)
        }
        PropArray => {
            s == "[" && f.after(head) == b
                || constructor("Array")
                || call.is_some_and(|open| {
                    matches!(f.prev(open), "map" | "filter" | "concat")
                        && f.at(open.wrapping_sub(2)) == "."
                        && open + 2 < b
                        && f.until(open + 1, b - 1, &[","]) + 2 >= b
                })
        }
        _ => false,
    };
    ok.then(|| f.span(a, b))
}

impl Checks<'_, '_> {
    fn react_props(&mut self, ix: &Index<'_>, tag: usize, end: usize) {
        let f = self.f;
        if ix.function_end(tag).is_none() {
            return;
        }
        let native = f.at(tag).starts_with(|c: char| c.is_ascii_lowercase());
        let mut i = tag + 1;
        while i < end {
            if f.t[i].kind != Kind::Tag || f.at(i + 1) != "=" || f.at(i + 2) != "{" {
                i = f.after(i);
                continue;
            }
            let start = i + 3;
            let stop = f.t[i + 2].pair;
            for (n, rule) in [PropJsx, PropArray, PropFunc, PropObject]
                .into_iter()
                .enumerate()
            {
                if self.level(rule) == 0
                    || native
                        && self.opts.native.native_props[n]
                            .iter()
                            .any(|key| key == "*" || key.eq_ignore_ascii_case(f.at(i)))
                {
                    continue;
                }
                if let Some(span) = prop_expression(f, start, stop, rule, 0) {
                    self.warn(rule, span);
                    continue;
                }
                if start + 1 != stop || !f.name(start) {
                    continue;
                }
                let Some(def) = ix.definition(start, f.at(start)) else {
                    continue;
                };
                let eq = if f.ts && f.at(def + 1) == ":" {
                    f.until(def + 2, start, &["=", ",", ";"])
                } else {
                    def + 1
                };
                if ix.function_end(def).is_none() && f.at(eq) != "=" {
                    continue;
                }
                let (span, init) = if rule == PropFunc && f.prev(def) == "function" {
                    (f.t[def].range(), None)
                } else if f.at(eq) == "=" {
                    if ix.function_end(def).is_none()
                        && matches!(f.prev(def), "var" | "const" | "let")
                    {
                        continue;
                    }
                    let mut last = eq + 1;
                    while last < start && !matches!(f.at(last), ";" | "," | "}" | ")" | "]") {
                        if last > eq + 1
                            && f.newline(last)
                            && matches!(f.at(last), "return" | "let" | "var" | "const" | "<")
                        {
                            break;
                        }
                        last = f.after(last)
                    }
                    let Some(init) = prop_expression(f, eq + 1, last, rule, 0) else {
                        continue;
                    };
                    (f.t[def].range(), (rule != PropFunc).then_some(init))
                } else {
                    continue;
                };
                let idx = self.out.len();
                self.warn(rule, span);
                if let Some(d) = self.out.get_mut(idx) {
                    d.secondary.extend(init);
                    d.secondary.push(f.t[start].range());
                }
            }
            i = stop + 1;
        }
    }
    pub(super) fn frameworks(&mut self, ix: &Index<'_>) {
        let f = self.f;
        let perf = [PropJsx, PropArray, PropFunc, PropObject]
            .into_iter()
            .any(|r| self.level(r) > 0);
        let next = self.opts.levels[FontDisplay as usize..=SyncScript as usize]
            .iter()
            .any(|v| matches!(v, Some(1 | 2)));
        let path = self.path.to_string_lossy();
        let parts: Vec<_> = path.split(['/', '\\']).collect();
        let app = parts.contains(&"app");
        let document = parts
            .windows(2)
            .any(|p| p[0] == "pages" && p[1].starts_with("_document"));
        let file_doc = parts.last().is_some_and(|p| p.starts_with("_document."));
        let pages = parts.windows(2).any(|p| p[0] == "pages" && p[1] != "api");
        let mut script = None;
        let mut head = None;
        let mut doc_head = None;
        let mut imported_head = false;
        let mut heads = Vec::new();
        let mut stack = Vec::new();
        let mut exported = Vec::new();
        let mut client = false;
        let mut async_names = Vec::new();
        if next {
            let mut j = 0;
            while literal_string(f, j) {
                if unquote(f.at(j)) == "use client" {
                    client = true
                }
                j += 1 + usize::from(f.at(j + 1) == ";");
            }
            for (i, t) in f.t.iter().enumerate() {
                if t.kind != Kind::Name || f.property(i) {
                    continue;
                }
                if matches!(f.at(i), "let" | "var" | "const") && f.at(i + 1) == "module" {
                    self.one(ModuleVar, i + 1)
                }
                if t.parent != u32::MAX {
                    continue;
                }
                if f.at(i) == "import" && !matches!(f.at(i + 1), "." | "(") {
                    let source = if literal_string(f, i + 1) {
                        i + 1
                    } else {
                        f.until(i + 1, f.t.len(), &["from", ";"]) + 1
                    };
                    if !literal_string(f, source) {
                        continue;
                    }
                    let end = source + 1 + usize::from(f.at(source + 1) == ";");
                    let name = f.name(i + 1).then(|| f.at(i + 1));
                    imported_head |=
                        (i + 1..source).any(|k| f.at(k) == "Head" && f.at(k + 1) != "as");
                    match unquote(f.at(source)) {
                        "next/script" => script = name,
                        "next/head" => {
                            head = name;
                            if document {
                                self.warn(HeadImport, f.span(i, end))
                            }
                        }
                        "next/document" => {
                            if !document {
                                self.warn(DocumentImport, f.span(i, end))
                            }
                            for k in i + 1..source {
                                if f.at(k) == "Head" {
                                    doc_head = Some(if f.at(k + 1) == "as" {
                                        f.at(k + 2)
                                    } else {
                                        "Head"
                                    })
                                }
                            }
                        }
                        _ => {}
                    }
                }
                if client {
                    if f.at(i) == "function" && f.prev(i) == "async" && f.name(i + 1) {
                        async_names.push(i + 1)
                    }
                    if matches!(f.at(i), "const" | "let" | "var")
                        && f.at(i + 2) == "="
                        && f.at(i + 3) == "async"
                    {
                        async_names.push(i + 1)
                    }
                }
                if file_doc && f.at(i) == "export" && f.at(i + 1) == "default" {
                    let k = i + 2;
                    let local = f.name(k) && !matches!(f.at(k), "class" | "function" | "async");
                    let mut a = k;
                    if local {
                        if let Some(def) = ix.definition(k, f.at(k)) {
                            a = def;
                        }
                    }
                    let mut b = a;
                    while b < f.t.len() && !matches!(f.at(b), ";" | "export") {
                        if f.at(b) == "{" {
                            b = f.after(b);
                            break;
                        }
                        b = f.after(b);
                    }
                    exported.push(a..b);
                }
                if pages && f.at(i) == "export" {
                    let k = i + 1 + usize::from(f.at(i + 1) == "async");
                    if matches!(f.at(k), "function" | "const" | "var" | "let") && f.name(k + 1) {
                        for expected in ["getStaticProps", "getStaticPaths", "getServerSideProps"] {
                            if one_edit(f.at(k + 1), expected) {
                                let range = f.t[k + 1].range();
                                self.emit(
                                    NextTypo,
                                    range.clone(),
                                    format!(
                                        "`{}` may be a typo. Did you mean `{expected}`?",
                                        f.at(k + 1)
                                    ),
                                    self.opts.suggest.then_some((range, expected)),
                                );
                            }
                        }
                    }
                }
            }
        }
        let mut i = 0;
        while i < f.t.len() {
            if client && f.at(i) == "export" && f.at(i + 1) == "default" {
                let k = if f.at(i + 2) == "async" && f.at(i + 3) == "function" {
                    i + 4
                } else {
                    i + 2
                };
                if f.at(k).starts_with(|c: char| c.is_ascii_uppercase()) {
                    if let Some(&id) = async_names.iter().find(|&&id| f.at(id) == f.at(k)) {
                        self.one(ClientAsync, id)
                    }
                }
            }
            if f.t[i].kind != Kind::Text || !matches!(f.at(i), "<" | "</") {
                i += 1;
                continue;
            }
            let end = opening_end(f, i);
            if f.at(i) == "</" {
                stack.pop();
                i = end + 1;
                continue;
            }
            let tag = i + 1;
            if end == tag {
                stack.push(tag);
                i = end + 1;
                continue;
            }
            if end < tag {
                break;
            }
            if perf {
                self.react_props(ix, tag, end)
            }
            let name = f.at(tag);
            let parent = stack.last().copied();
            let self_close = f.prev(end) == "/";
            if !self_close {
                stack.push(tag)
            }
            if !next {
                i = tag + 1;
                continue;
            }
            let find = |key| attr(f, tag, end, key);
            let src = find("src");
            let href = find("href");
            let url = value(f, href).unwrap_or("");
            let source = value(f, src).unwrap_or("");
            let full = f.span(i, end + 1);
            if name == "Head" && imported_head {
                heads.push(tag)
            }
            match name {
                "head" if !app => self.warn(HeadElement, full),
                "img" if !parent.is_some_and(|k| f.at(k) == "picture") => {
                    if let Some(k) = src.filter(|_| value(f, src).is_some()) {
                        self.pair(
                            ImgElement,
                            f.t[tag].range(),
                            f.t[k + 2].range(),
                            RULES[ImgElement as usize].3,
                        )
                    } else {
                        self.one(ImgElement, tag)
                    }
                }
                "style" if file_doc && find("jsx").is_some() => self.warn(StyledJsx, full),
                "a" if !url.is_empty()
                    && !url.starts_with('#')
                    && !url.starts_with("//")
                    && !url.split('/').next().unwrap().contains(':')
                    && find("download").is_none()
                    && value(f, find("target")) != Some("_blank") =>
                {
                    self.warn(HtmlLink, full)
                }
                "link" => {
                    let rel = value(f, find("rel"));
                    if rel == Some("stylesheet")
                        && value(f, href).is_some()
                        && !url.starts_with("https://")
                        && !url.starts_with("http://")
                    {
                        self.one(CssTag, tag)
                    }
                    if url.starts_with("https://fonts.gstatic.com") && rel != Some("preconnect") {
                        self.one(Preconnect, tag)
                    }
                    if url.starts_with("https://fonts.googleapis.com/css") {
                        match query(url, "display") {
                            Some(v @ ("auto" | "block" | "fallback")) => {
                                if let Some(k) = href {
                                    self.emit(
                                        FontDisplay,
                                        f.span(k, k + 3),
                                        format!("`{v}` is not a recommended font-display value."),
                                        None,
                                    )
                                }
                            }
                            None => self.one(FontDisplay, tag),
                            _ => {}
                        }
                        if !file_doc {
                            self.warn(CustomFont, full)
                        } else if !exported.iter().any(|r| r.contains(&i)) {
                            self.emit(CustomFont,full,"Using `<link />` outside of `<Head>` will disable automatic font optimization. This is discouraged.",None)
                        }
                    }
                }
                "title" => {
                    if let Some(k) = parent.filter(|&k| Some(f.at(k)) == doc_head) {
                        self.one(TitleHead, k)
                    }
                }
                "script" => {
                    if src.is_some() && find("async").is_none() && find("defer").is_none() {
                        self.one(SyncScript, tag)
                    }
                    if source.contains("www.google-analytics.com/analytics.js")
                        || source.contains("www.googletagmanager.com/gtag/js")
                        || find("dangerouslySetInnerHTML").is_some()
                            && [
                                "www.google-analytics.com/analytics.js",
                                "www.googletagmanager.com/gtm.js",
                            ]
                            .iter()
                            .any(|pat| f.src[full.clone()].contains(pat))
                    {
                        self.one(Analytics, tag)
                    }
                }
                _ if script == Some(name) => {
                    if let Some(k) = parent.filter(|&k| Some(f.at(k)) == head) {
                        self.one(ScriptHead, k)
                    }
                    let strategy = find("strategy");
                    if let Some(k) = strategy.filter(|_| {
                        !app && !document && value(f, strategy) == Some("beforeInteractive")
                    }) {
                        self.warn(Interactive, f.span(k, k + 3))
                    }
                    if find("id").is_none()
                        && (!self_close && f.at(end + 1) != "</"
                            || find("dangerouslySetInnerHTML").is_some())
                        && !has_id_spread(f, tag, end)
                    {
                        self.one(InlineScript, tag)
                    }
                }
                _ => {}
            }
            if (name == "script" || Some(name) == script) && !source.is_empty() {
                if let Some(k) = src {
                    self.polyfill(source, f.span(k, k + 3))
                }
            }
            // Attribute expressions can themselves contain JSX.
            i = tag + 1;
        }
        if heads.len() > 1 {
            let idx = self.out.len();
            self.one(MultiHead, heads[0]);
            if let Some(d) = self.out.get_mut(idx) {
                d.secondary
                    .extend(heads[1..].iter().map(|&k| f.t[k].range()))
            }
        }
    }

    fn polyfill(&mut self, source: &str, span: Range<usize>) {
        if self.level(Polyfill) == 0 {
            return;
        }
        if source.starts_with("https://cdn.polyfill.io/v2/")
            || source.starts_with("https://polyfill.io/v3/")
        {
            self.warn(Polyfill, span);
            return;
        }
        if ![
            "https://polyfill-fastly.net/",
            "https://polyfill-fastly.io/",
            "https://cdnjs.cloudflare.com/polyfill/",
        ]
        .iter()
        .any(|url| source.starts_with(url))
        {
            return;
        }
        let Some(names) = query(source, "features") else {
            return;
        };
        let names = names.replace("%2C", ",");
        let features: Vec<_> = names.split(',').filter(|s| bundled(s)).collect();
        if !features.is_empty() {
            let verb = if features.len() == 1 { "is" } else { "are" };
            self.emit(Polyfill,span,format!("No duplicate polyfills from Polyfill.io are allowed. {} {verb} already shipped with Next.js.",features.join(", ")),None);
        }
    }
}
fn bundled(s: &str) -> bool {
    let (object, key) = s.rsplit_once('.').unwrap_or(("", s));
    match object {
        "" => matches!(
            key,
            "Map"
                | "Reflect"
                | "Set"
                | "WeakSet"
                | "WeakMap"
                | "Symbol"
                | "Promise"
                | "URL"
                | "URLSearchParams"
                | "es5"
                | "es6"
                | "es7"
                | "es2015"
                | "es2016"
                | "es2017"
                | "es2018"
                | "es2019"
        ),
        "Array" => matches!(key, "from" | "of"),
        "Array.prototype" => matches!(
            key,
            "@@iterator"
                | "at"
                | "copyWithin"
                | "fill"
                | "find"
                | "findIndex"
                | "flat"
                | "flatMap"
                | "includes"
        ),
        "Number" => matches!(
            key,
            "EPSILON"
                | "Epsilon"
                | "MAX_SAFE_INTEGER"
                | "MIN_SAFE_INTEGER"
                | "isFinite"
                | "isInteger"
                | "isNaN"
                | "isSafeInteger"
                | "parseFloat"
                | "parseInt"
        ),
        "Object" => matches!(
            key,
            "assign"
                | "entries"
                | "fromEntries"
                | "getOwnPropertyDescriptor"
                | "getOwnPropertyDescriptors"
                | "is"
                | "keys"
                | "values"
        ),
        "String.prototype" => matches!(
            key,
            "@@iterator"
                | "codePointAt"
                | "endsWith"
                | "includes"
                | "padEnd"
                | "padStart"
                | "repeat"
                | "startsWith"
                | "trimEnd"
                | "trimStart"
        ),
        "String" => matches!(key, "fromCodePoint" | "raw"),
        _ => matches!(
            s,
            "URL.prototype.toJSON"
                | "Function.prototype.name"
                | "Promise.prototype.finally"
                | "Symbol.asyncIterator"
        ),
    }
}
fn literal_string(f: &File<'_>, k: usize) -> bool {
    f.t.get(k).is_some_and(|t| t.kind == Kind::String)
}
fn unquote(s: &str) -> &str {
    s.trim_matches(['\'', '"'])
}
fn has_id_spread(f: &File<'_>, tag: usize, end: usize) -> bool {
    let mut i = tag + 1;
    while i < end {
        if f.at(i) == "{"
            && f.at(i + 1) == "..."
            && (f.at(i + 2) != "{" || (i + 3..f.t[i].pair).any(|k| unquote(f.at(k)) == "id"))
        {
            return true;
        }
        i = f.after(i)
    }
    false
}
