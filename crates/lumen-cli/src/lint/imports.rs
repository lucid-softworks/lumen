//! Static module declarations share one per-file index. Calls to require()
//! and dynamic imports can occur inside expressions and are visited separately.
use super::{
    node, paths,
    rules::{Checks, Rule::*, RULES},
    scan::{File, Kind},
    scope::Index,
};
use std::collections::{HashMap, HashSet};
use std::ops::Range;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Form {
    Bare,
    Named,
    Namespace,
    Default,
    Star,
}
type ModuleKey<'a> = (&'a str, u8, Vec<(&'a str, &'a str)>);
#[derive(Clone, Copy)]
struct Import {
    i: usize,
    end: usize,
    first: usize,
    head: usize,
    source: usize,
    typed: bool,
}
struct Decl {
    form: Form,
    typed: bool,
    source: usize,
    export: bool,
    combined: bool,
    span: Range<usize>,
}
impl Decl {
    fn mergeable(&self, b: &Self) -> bool {
        use Form::*;
        if self.combined {
            return true;
        }
        match (self.form, b.form) {
            (Bare, _) | (_, Bare) => true,
            (Star, _) | (_, Star) => self.form == b.form,
            (Namespace, Named) | (Named, Namespace) => false,
            (Named, Default) | (Default, Named) => !self.typed || !b.typed,
            _ => true,
        }
    }
}
fn value<'a>(f: &File<'a>, i: usize) -> &'a str {
    f.at(i).trim_matches(['\'', '"', '`'])
}
fn literal(f: &File<'_>, i: usize) -> bool {
    f.t.get(i).is_some_and(|t| {
        t.kind == Kind::String
            || t.kind == Kind::Text && f.at(i).starts_with('`') && f.at(i).ends_with('`')
    })
}
fn skip_semi(f: &File<'_>, i: usize) -> usize {
    i + usize::from(f.at(i) == ";")
}
fn stmt_end(f: &File<'_>, i: usize) -> usize {
    let mut first = i;
    for prefix in ["export", "default", "async", "declare"] {
        if f.at(first) == prefix {
            first += 1
        }
    }
    let block = matches!(
        f.at(first),
        "function" | "class" | "interface" | "enum" | "namespace"
    );
    let mut j = i;
    while j < f.t.len() {
        let s = f.at(j);
        if s == ";" {
            return j + 1;
        }
        if j > i
            && (matches!(s, "export" | "import")
                && f.prev(j) != "export"
                && !matches!(f.at(j + 1), "(" | ".")
                || (f.newline(j)
                    && (f.name(j) || literal(f, j))
                    && !matches!(
                        f.prev(j),
                        "=" | ","
                            | "."
                            | "+"
                            | "-"
                            | "&&"
                            | "||"
                            | "?"
                            | ":"
                            | "export"
                            | "default"
                            | "from"
                            | "import"
                            | "as"
                            | "type"
                            | "const"
                            | "let"
                            | "var"
                            | "function"
                            | "class"
                            | "async"
                            | "extends"
                            | "=>"
                    )
                    && !matches!(s, "as" | "from" | "extends" | "with" | "assert")))
        {
            break;
        }
        j = f.after(j);
        if s == "{" && (block || j > 0 && i == f.t[j - 1].pair) {
            break;
        }
    }
    j
}
fn ignored(patterns: &[String], name: &str) -> bool {
    if name.contains("\\u") && node::property_display(name).contains("\\u") {
        return false;
    }
    patterns.iter().any(|pattern| {
        (pattern.contains('/') || pattern.contains("**") || !name.contains('/'))
            && paths::matches(pattern, name)
    })
}

impl Checks<'_, '_> {
    pub(super) fn import_checks(&mut self, ix: &Index<'_>) {
        let f = self.f;
        let o = &self.opts.native.imports;
        let mut requests = Vec::new();
        let mut duplicates: HashMap<ModuleKey<'_>, Vec<Import>> = HashMap::new();
        let mut distinct = HashSet::new();
        let mut excessive = None;
        let mut grouped: HashMap<(Option<&str>, bool), Vec<Range<usize>>> = HashMap::new();
        let mut exports = Vec::new();
        let mut last_nonexport = 0;
        let mut found_module = false;
        let mut relative = false;
        let mut non_import = false;
        let mut prologue = true;
        let mut skip_default = false;
        let mut entries = 0;
        let mut last_named = None;
        let mut common = Vec::new();
        let mut prev_require = None;
        let mut i = 0;
        while i < f.t.len() {
            let end = stmt_end(f, i);
            let export = f.at(i) == "export" && !matches!(f.at(i + 1), "=" | "import");
            let import = f.at(i) == "import" && !matches!(f.at(i + 1), "(" | ".");
            let span = f.span(i, end);
            if export {
                exports.push(span.clone())
            } else {
                last_nonexport = i
            }
            let req = !import
                && f.at(i + 2) != "@"
                && (i..end).any(|k| {
                    f.at(k) == "require"
                        && f.at(k + 1) == "("
                        && literal(f, k + 2)
                        && ix.function_end(k).is_none()
                        && !f.property(k)
                });
            if !req {
                if let Some((a, b)) = prev_require.take() {
                    self.import_spacing(a, b, "require")
                }
            }
            if req {
                prev_require = Some((i, end))
            }
            if !import && !export {
                if !prologue || !literal(f, i) {
                    non_import = true;
                    prologue = false
                }
                i = end;
                continue;
            }
            found_module = true;
            prologue = false;
            if import && non_import {
                self.warn(ImportFirst, span.clone())
            }
            non_import |= export;
            let typed = f.at(i + 1) == "type" && !matches!(f.at(i + 2), "from" | "," | "=");
            let first = i + 1 + usize::from(typed);
            let mut head = first;
            if f.name(first) && f.at(first + 1) == "," {
                head += 2
            }
            let list = f.at(head) == "{";
            let star = f.at(head) == "*";
            let bare = import && literal(f, first);
            let after = if list {
                f.after(head)
            } else if star && f.at(head + 1) == "as" {
                head + 3
            } else {
                head + 1
            };
            let source = if bare {
                Some(first)
            } else if (import || list || star) && f.at(after) == "from" && literal(f, after + 1) {
                Some(after + 1)
            } else {
                None
            };
            let name = source.map(|k| value(f, k));
            let form = if bare || list && f.at(head + 1) == "}" {
                Form::Bare
            } else if list {
                Form::Named
            } else if star {
                if export && f.at(head + 1) != "as" {
                    Form::Star
                } else {
                    Form::Namespace
                }
            } else {
                Form::Default
            };
            if let Some(k) = source {
                let path = value(f, k);
                self.module_path(i, end, k);
                if (!export || o.include_exports) && self.level(NoDuplicateImports) > 0 {
                    if export && list {
                        let mut j = head + 1;
                        let stop = f.t[head].pair;
                        while j < stop {
                            let next = f.until(j, stop, &[","]);
                            if next > j {
                                requests.push(Decl {
                                    combined: head > first,
                                    form,
                                    typed,
                                    source: k,
                                    export,
                                    span: f.span(j, next),
                                })
                            }
                            j = next + 1;
                        }
                    } else {
                        requests.push(Decl {
                            combined: head > first,
                            form,
                            typed,
                            source: k,
                            export,
                            span: if export { span.clone() } else { f.t[k].range() },
                        });
                    }
                }
                if import {
                    if o.absolute_first && relative && !path.starts_with(['.', '/']) {
                        self.emit(
                            ImportFirst,
                            f.t[k].range(),
                            "Relative imports before absolute imports are prohibited",
                            None,
                        )
                    }
                    relative |= path.starts_with(['.', '/']);
                    if bare && !ignored(&o.unassigned, path) {
                        self.warn(UnassignedImport, span.clone())
                    }
                    if star
                        && f.at(head + 1) == "as"
                        && f.name(head + 2)
                        && !o.namespace.iter().any(|pat| paths::matches(pat, path))
                    {
                        self.one(WildcardImport, head + 2)
                    }
                    let (all_types, any_types) =
                        self.import_specifiers(i, end, first, head, typed, path);
                    if (!o.skip_types || !(typed || all_types))
                        && (!matches!(form, Form::Bare) || head > first)
                        && distinct.insert(path)
                        && distinct.len() == o.max.unwrap_or(10).saturating_add(1)
                    {
                        excessive = Some(k)
                    }
                    if self.level(DuplicateModules) > 0 {
                        // Preserve the query on unresolved specifiers. Only a
                        // resolved file path can establish that two URLs alias.
                        let path = if !o.query
                            && path.starts_with('.')
                            && path.contains('?')
                            && self
                                .path
                                .parent()
                                .is_some_and(|p| p.join(path.split('?').next().unwrap()).is_file())
                        {
                            path.split('?').next().unwrap()
                        } else {
                            path
                        };
                        let group = if star {
                            1
                        } else if (typed || all_types) && (!o.inline || !list) {
                            if list {
                                2
                            } else {
                                3
                            }
                        } else {
                            0
                        };
                        let mut attrs = Vec::new();
                        if matches!(f.at(k + 1), "with" | "assert") && f.at(k + 2) == "{" {
                            let mut a = k + 3;
                            while a + 2 < f.t[k + 2].pair {
                                attrs.push((value(f, a), value(f, a + 2)));
                                a += 4
                            }
                            attrs.sort_unstable();
                        }
                        let item = Import {
                            i,
                            end,
                            first,
                            head,
                            source: k,
                            typed,
                        };
                        if group == 0 && any_types && !o.inline {
                            duplicates
                                .entry((path, 2, attrs.clone()))
                                .or_default()
                                .push(item);
                        }
                        duplicates
                            .entry((path, group, attrs))
                            .or_default()
                            .push(item);
                    }
                }
            }
            if import {
                if f.at(end) != "import" || matches!(f.at(end + 1), "(" | ".") {
                    self.import_spacing(i, end, "import")
                }
            } else if f.at(first) == "default" {
                skip_default = true;
                self.one(NoDefaultExport, first);
                self.anonymous(i, end);
                if matches!(f.at(first + 2), "" | ";") || first + 2 == end {
                    self.mutable_ref(ix, first + 1)
                }
            } else {
                let type_export = typed || matches!(f.at(first), "interface" | "declare");
                skip_default |= type_export || form == Form::Star;
                let mut count = 0;
                let mut named = false;
                let mut label = span.clone();
                if list {
                    let mut j = head + 1;
                    let close = f.t[head].pair;
                    while j < close {
                        let next = f.until(j, close, &[","]);
                        if next > j {
                            let local = j + usize::from(
                                f.at(j) == "type" && j + 1 < next && f.at(j + 1) != "as",
                            );
                            if local != j {
                                skip_default = true
                            }
                            if value(f, next - 1) == "default" {
                                self.one(NoDefaultExport, next - 1);
                                skip_default = true
                            } else {
                                named = true
                            }
                            if source.is_none() {
                                self.mutable_ref(ix, local)
                            } else if !o.any {
                                label = f.span(j, next)
                            }
                            count += 1;
                        }
                        j = next + 1;
                    }
                } else {
                    if matches!(f.at(first), "let" | "var") {
                        self.mutable_decl(first, end)
                    }
                    count = 1;
                    if matches!(f.at(first), "let" | "var" | "const") {
                        let mut k = first + 1;
                        if matches!(f.at(k), "{" | "[") {
                            // A second binding nested anywhere in the pattern makes this a multi-export declaration.
                            if (k + 1..f.t[k].pair)
                                .any(|j| f.at(j) == "," && !matches!(f.at(j + 1), "}" | "]"))
                            {
                                count += 1
                            }
                        }
                        while k < end {
                            if f.at(k) == "," {
                                count += 1
                            }
                            k = f.after(k)
                        }
                    }
                    named = true
                }
                if named || count == 0 {
                    self.warn(NamedExport, span.clone())
                }
                if !star {
                    grouped
                        .entry((name, type_export))
                        .or_default()
                        .push(span.clone())
                }
                if count > 0 {
                    entries += count;
                    last_named = Some(label)
                }
            }
            i = end;
        }
        for span in exports {
            if span.start < f.t[last_nonexport].start {
                self.warn(ExportsLast, span)
            }
        }
        for spans in grouped.into_values().filter(|s| s.len() > 1) {
            for span in spans {
                self.warn(GroupExports, span)
            }
        }
        if let Some(label) = last_named.filter(|_| !skip_default && (entries == 1 || o.any)) {
            if o.any {
                self.emit(
                    PreferDefault,
                    label,
                    "Prefer default export to be present on every file that has export.",
                    None,
                )
            } else {
                self.warn(PreferDefault, label)
            }
        }
        if let Some(k) = excessive {
            self.emit(
                MaxDeps,
                f.t[k].range(),
                format!(
                    "File has too many dependencies ({}). Maximum allowed is {}.",
                    distinct.len(),
                    o.max.unwrap_or(10)
                ),
                None,
            )
        }
        if !requests.is_empty() {
            self.duplicate_declarations(&requests)
        }
        for ((name, _, _), v) in duplicates {
            if v.len() > 1 {
                if v.iter().any(|d| d.typed)
                    && v.iter().any(|d| d.first == d.source)
                    && v.iter().all(|d| d.typed || d.first == d.source)
                {
                    for typed in [false, true] {
                        let subset: Vec<_> =
                            v.iter().filter(|d| d.typed == typed).copied().collect();
                        if subset.len() > 1 {
                            self.duplicate_modules(name, &subset)
                        }
                    }
                } else {
                    self.duplicate_modules(name, &v)
                }
            }
        }
        for (k, t) in f.t.iter().enumerate() {
            if t.kind != Kind::Name || f.property(k) {
                continue;
            }
            match f.at(k) {
                "require" | "define" | "import" if f.at(k + 1) == "(" => self.import_call(k, ix),
                "require"
                    if f.prev(k) == "("
                        && f.at(k + 1) == ")"
                        && f.at(k + 2) == "("
                        && literal(f, k + 3)
                        && value(f, k + 3).starts_with("../") =>
                {
                    self.one(ParentImport, k + 3)
                }
                "module" | "exports" if ix.global(k, f.at(k)) => self.common_export(k, &mut common),
                "import" if f.at(k + 1) == "." && f.at(k + 2) == "meta" => found_module = true,
                _ => {}
            }
        }
        if common.len() > 1 {
            for span in common {
                self.emit(GroupExports,span,"Multiple CommonJS exports; consolidate all exports into a single assignment to `module.exports`",None)
            }
        }
        if !found_module {
            self.warn(Unambiguous, 0..0)
        }
    }

    fn import_specifiers(
        &mut self,
        i: usize,
        end: usize,
        first: usize,
        head: usize,
        typed: bool,
        path: &str,
    ) -> (bool, bool) {
        let f = self.f;
        if f.at(head) != "{" {
            return (false, false);
        }
        let close = f.t[head].pair;
        if close == head + 1 {
            let range = f.span(i, end);
            let edit = if head > first {
                Some((f.t[first].end..f.t[close + 1].start, " "))
            } else if typed || self.opts.suggest {
                Some((range.clone(), ""))
            } else {
                None
            };
            let edit = edit.filter(|(span, _)| {
                !f.comments
                    .iter()
                    .any(|c| c.start < span.end && c.end > span.start)
            });
            self.emit(EmptyNamed, range, RULES[EmptyNamed as usize].3, edit);
            return (false, false);
        }
        let before = self.out.len();
        let style = self.opts.native.imports.type_style.as_str();
        let decl = path
            .rsplit('/')
            .next()
            .is_some_and(|p| p.contains(".d.") && p.ends_with(".ts"))
            || path.ends_with(".d.cts")
            || path.ends_with(".d.mts");
        let mut inline = Vec::new();
        let mut values = first != head;
        let mut k = head + 1;
        while k < close {
            let next = f.until(k, close, &[","]);
            if f.at(k) == "type" && k + 1 < next && f.at(k + 1) != "as" {
                inline.push(f.span(k, next))
            } else {
                values = true;
                if value(f, k) == "default" {
                    self.one(NamedDefault, k)
                }
            }
            k = next + 1;
        }
        let has_types = !inline.is_empty();
        let attrs = matches!(f.at(close + 3), "with" | "assert");
        if typed && style == "prefer-inline" && !decl && !attrs {
            self.emit(
                ImportTypes,
                f.span(i, end),
                "Prefer using inline type specifiers instead of a top-level type-only import.",
                None,
            )
        } else if !typed && !inline.is_empty() && (values || !attrs) {
            if decl
                || !matches!(
                    style,
                    "prefer-inline" | "prefer-top-level-if-only-type-imports"
                )
            {
                for span in inline {
                    if decl {
                        self.emit(ImportTypes,span,"Type imports from declaration files must use top-level `import type` syntax.",None)
                    } else {
                        self.warn(ImportTypes, span)
                    }
                }
            } else if style == "prefer-top-level-if-only-type-imports" && !values {
                self.emit(ImportTypes,f.span(i,end),"Prefer using a top-level type-only import instead of inline type specifiers when there are only type imports.",None)
            }
        }
        if self.opts.fix && (!attrs || self.opts.suggest) {
            if let Some(d) = self.out[before..]
                .iter_mut()
                .find(|d| d.rule.as_deref() == Some(ImportTypes.name()))
            {
                let item = Import {
                    i,
                    end,
                    first,
                    head,
                    source: close + 2,
                    typed,
                };
                d.fix = rewrite_type_specifiers(f, &item);
            }
        }
        (!values, has_types)
    }
    fn import_spacing(&mut self, i: usize, end: usize, word: &str) {
        let f = self.f;
        if self.level(NewlineImport) == 0 || end >= f.t.len() {
            return;
        }
        let o = &self.opts.native.imports;
        let range = f.span(i, end);
        let gap = &f.src[range.end..f.t[end].start];
        let count = o.lines.unwrap_or(1);
        let lines = if o.comments {
            gap.find('/')
                .filter(|n| gap[..*n].contains('\n'))
                .map_or(gap, |n| &gap[..n])
        } else {
            gap
        };
        let actual = lines.bytes().filter(|c| *c == b'\n').count();
        if actual <= count || o.exact && actual != count + 1 {
            let idx = self.out.len();
            let s = if count == 1 { "" } else { "s" };
            self.emit(NewlineImport,range.clone(),format!("Expected {count} empty line{s} after {word} statement not followed by another {word}."),None);
            if self.opts.fix && self.out.len() > idx && (lines.trim().is_empty() || actual <= count)
            {
                let nl = if f.src.contains("\r\n") { "\r\n" } else { "\n" };
                let edit = if actual <= count {
                    let pos = range.end + lines.find('\n').map_or(0, |p| p + 1);
                    (pos..pos, nl.repeat(count + 1 - actual))
                } else {
                    let n = lines.rfind('\n').map_or(0, |p| p + 1);
                    (range.end..range.end + n, nl.repeat(count + 1))
                };
                self.out[idx].fix = Some(edit)
            }
        }
    }
    fn module_path(&mut self, i: usize, end: usize, k: usize) {
        let f = self.f;
        let o = &self.opts.native.imports;
        let name = value(f, k);
        let require = f.at(i) == "require";
        let dynamic = f.at(i + 1) == "(";
        let export = f.at(i) == "export" && !matches!(f.at(i + 1), "=" | "import");
        let decoded = node::property_display(name);
        let rel = decoded.trim_start_matches("./");
        if rel == ".." || rel.starts_with("../") {
            self.one(ParentImport, k)
        }
        if name.starts_with('/') && (require && !o.skip_cjs || !export && !dynamic && !o.skip_esm) {
            self.one(AbsolutePath, k)
        }
        if self.level(NodeModules) != 0
            && !o.allow_node.iter().any(|a| a == name)
            && (name.starts_with("node:")
                || node::require_group(name) == 2
                || matches!(
                    name,
                    "assert/strict"
                        | "dns/promises"
                        | "fs/promises"
                        | "inspector/promises"
                        | "path/posix"
                        | "path/win32"
                        | "readline/promises"
                        | "stream/consumers"
                        | "stream/promises"
                        | "stream/web"
                        | "timers/promises"
                        | "util/types"
                        | "wasi"
                ))
        {
            self.emit(
                NodeModules,
                if require && i >= 3 && f.prev(i) == "=" && f.at(i - 3) == "import" {
                    f.span(i - 3, skip_semi(f, end))
                } else {
                    f.span(i, end)
                },
                format!(
                    "Do not import Node.js builtin module `{}`",
                    node::property_display(name)
                ),
                None,
            )
        }
        if name.contains('!') && self.level(WebpackLoader) != 0 {
            self.emit(
                WebpackLoader,
                f.t[k].range(),
                format!("Unexpected `!` in `{}`.", node::property_display(name)),
                None,
            )
        }
    }
    fn import_call(&mut self, i: usize, ix: &Index<'_>) {
        let f = self.f;
        let o = &self.opts.native.imports;
        let start = i + 2;
        let close = f.t[i + 1].pair;
        if start >= close {
            return;
        }
        let end = f.until(start, close, &[","]);
        let dynamic = f.at(i) == "import";
        let require = f.at(i) == "require";
        if !dynamic
            && f.at(start) == "["
            && end + 1 < close
            && f.until(end + 1, close, &[","]) + 1 >= close
        {
            if f.t[i].parent == u32::MAX {
                self.one(Amd, i)
            }
            if o.amd {
                let mut k = start + 1;
                while k < f.t[start].pair {
                    if literal(f, k) && value(f, k).starts_with('/') {
                        self.one(AbsolutePath, k)
                    }
                    k = f.after(k)
                }
            }
        }
        if !dynamic && !require {
            return;
        }
        if end != start + 1 || !literal(f, start) {
            if require && f.at(start) != "..." {
                self.one(DynamicRequire, i)
            }
            if dynamic && o.dynamic_import {
                self.warn(DynamicRequire, f.span(start, end))
            }
            return;
        }
        if require && end + 1 < close {
            return;
        }
        self.module_path(i, close + 1, start);
        if require && ix.global(i, "require") {
            let conditional = ix.function_end(i).is_some()
                || matches!(f.prev(i), "?" | ":" | "||" | "&&" | "??" | ")")
                || f.at(f.t[i].parent as usize) == "{";
            if !o.allow_require && (!conditional || o.forbid_conditional) {
                self.warn(CommonJs, f.span(i, close + 1))
            }
            if (matches!(f.prev(i), "" | ";" | "{" | "}") || f.newline(i))
                && (matches!(f.at(close + 1), "" | ";" | "}") || f.newline(close + 1))
                && !ignored(&o.unassigned, value(f, start))
            {
                self.emit(
                    UnassignedImport,
                    f.span(i, skip_semi(f, close + 1)),
                    "A `require()` style import is forbidden.",
                    None,
                )
            }
        }
    }
    fn common_export(&mut self, i: usize, common: &mut Vec<Range<usize>>) {
        let f = self.f;
        let Some((name, end)) = f.member(i + 1) else {
            return;
        };
        let module = f.at(i) == "module";
        if module && name != "exports" {
            return;
        }
        let mut eq = end;
        if module {
            if let Some((_, j)) = f.member(end) {
                eq = j
            }
        }
        if f.at(eq) == "=" {
            let mut last = f.until(eq + 1, f.t.len(), &[";", ",", "}", ")"]);
            if f.t[i].parent == u32::MAX {
                last = last.min(stmt_end(f, i))
            }
            if f.prev(last) == ";" {
                last -= 1
            }
            common.push(f.span(i, last));
        }
        // Oxlint 1.99 reports the member and the assigned expression
        // independently. Object exports can therefore have two labels
        // at the same location, even when primitive exports are allowed.
        if module && self.level(CommonJs) != 0 && !self.opts.native.imports.primitive {
            self.emit(
                CommonJs,
                f.span(i, end),
                "Expected export instead of exports",
                None,
            )
        }
        let rhs = eq + 1;
        let function = f.at(rhs) == "function" || f.at(f.after(rhs)) == "=>";
        if self.level(CommonJs) != 0
            && (!module
                || f.at(eq) != "="
                || f.at(rhs) == "{"
                    && !(f.prev(i) == "=" && matches!(f.at(i.wrapping_sub(3)), "" | ";" | "}"))
                || (matches!(f.prev(i), "" | ";" | "}") && !literal(f, rhs) && !function))
        {
            self.emit(
                CommonJs,
                f.span(i, end),
                format!(
                    "Expected export instead of {}",
                    node::property_display(name)
                ),
                None,
            )
        }
    }
    fn mutable_decl(&mut self, k: usize, end: usize) {
        let f = self.f;
        if self.level(MutableExports) != 0 {
            self.emit(
                MutableExports,
                f.span(k, end),
                format!(
                    "Exporting mutable '{}' binding, use 'const' instead.",
                    f.at(k)
                ),
                None,
            )
        }
    }
    fn mutable_ref(&mut self, ix: &Index<'_>, k: usize) {
        let f = self.f;
        if self.level(MutableExports) == 0 || !f.name(k) {
            return;
        }
        if let Some(def) = ix.definition(k, f.at(k)) {
            if matches!(f.prev(def), "var" | "let") {
                self.mutable_decl(def - 1, stmt_end(f, def - 1))
            }
        }
    }
    fn anonymous(&mut self, i: usize, end: usize) {
        if self.level(AnonymousDefault) == 0 {
            return;
        }
        let f = self.f;
        let mut j = i + 2;
        let mut last = end - usize::from(f.prev(end) == ";");
        while f.at(j) == "(" && f.after(j) == last {
            last -= 1;
            j += 1
        }
        if j >= last {
            return;
        }
        if j > i + 2 && (matches!(f.at(j), "function" | "class") || f.at(f.after(j)) == "as") {
            return;
        }
        if f.at(j) == "async" && j + 1 < last {
            j += 1
        }
        let (flag, what) = match f.at(j) {
            "function" if f.at(j + 1) == "(" || f.at(j + 1) == "*" && f.at(j + 2) == "(" => {
                ("allowAnonymousFunction", "function")
            }
            "class" if matches!(f.at(j + 1), "{" | "extends") => ("allowAnonymousClass", "class"),
            "new" => ("allowNew", "instance"),
            _ if f.at(f.after(j)) == "=>" => ("allowArrowFunction", "arrow function"),
            "{" => ("allowObject", "object"),
            "[" => ("allowArray", "array"),
            _ if f.at(j + 1) == "(" || f.at(j + 1) == "." && f.prev(last) == ")" => {
                ("allowCallExpression", "call result")
            }
            _ if literal(f, j)
                || matches!(f.t[j].kind, Kind::Number | Kind::Regex)
                || matches!(f.at(j), "true" | "false" | "null") =>
            {
                ("allowLiteral", "literal")
            }
            _ => return,
        };
        if self.opts.native.imports.anonymous.iter().any(|s| s == flag)
            == (flag != "allowCallExpression")
        {
            return;
        }
        let msg = if matches!(what, "function" | "class") {
            format!("Unexpected default export of anonymous {what}")
        } else {
            format!("Assign {what} to a variable before exporting as module default")
        };
        self.emit(AnonymousDefault, f.span(i, end), msg, None)
    }
}
impl Checks<'_, '_> {
    fn duplicate_declarations(&mut self, requests: &[Decl]) {
        let o = &self.opts.native.imports;
        let f = self.f;
        let bound = requests.iter().any(|d| !d.export && d.form != Form::Bare);
        let mut seen: HashMap<&str, Vec<&Decl>> = HashMap::new();
        // Re-exports can refer to an import later in the file. Check them
        // after collecting bindings, keeping the first source as the label.
        for d in requests
            .iter()
            .filter(|d| !d.export)
            .chain(requests.iter().filter(|d| d.export))
        {
            if !d.export && bound && d.form == Form::Bare {
                continue;
            }
            let name = value(f, d.source);
            let group = seen.entry(name).or_default();
            if let Some(first) = group.first().filter(|_| {
                group.iter().any(|prev| {
                    if prev.source == d.source || o.separate_types && d.typed != prev.typed {
                        return false;
                    }
                    d.mergeable(prev)
                })
            }) {
                let kind = if d.export { "export" } else { "import" };
                self.pair(
                    NoDuplicateImports,
                    d.span.clone(),
                    first.span.clone(),
                    format!("'{name}' {kind} is duplicated"),
                );
            } else if !group
                .iter()
                .any(|other| other.form == d.form && other.typed == d.typed)
            {
                group.push(d)
            }
        }
    }

    fn duplicate_modules(&mut self, name: &str, items: &[Import]) {
        let f = self.f;
        let msg = if name.len() > 16 {
            "Modules should not be imported multiple times in the same file".into()
        } else {
            format!("Module '{name}' is imported more than once in this file")
        };
        let idx = self.out.len();
        self.emit(DuplicateModules, f.t[items[0].source].range(), msg, None);
        if let Some(d) = self.out.get_mut(idx) {
            d.secondary
                .extend(items[1..].iter().map(|v| f.t[v.source].range()));
            if self.opts.fix {
                d.fix = merge_imports(f, items)
            }
        }
    }
}

// One atomic replacement keeps intervening source intact and participates
// in normal overlap detection. Preserve comments and module evaluation.
fn merge_imports(f: &File<'_>, items: &[Import]) -> Option<(Range<usize>, String)> {
    let first = items.first()?;
    let last = items.last()?;
    let mut range = f.span(first.i, last.end);
    // Only comments inside named specifier lists can move with them.
    let mut group = 0;
    for r in f
        .comments
        .iter()
        .filter(|r| r.start < range.end && r.end > range.start)
    {
        while items
            .get(group)
            .is_some_and(|v| f.t[v.end - 1].end <= r.start)
        {
            group += 1
        }
        let v = items.get(group)?;
        if f.at(v.head) != "{" || f.t[v.head].end > r.start || f.t[f.t[v.head].pair].start < r.end {
            return None;
        }
    }
    // Never move the first runtime import ahead of intervening modules.
    if first.typed && items.iter().any(|v| !v.typed) && items.windows(2).any(|p| p[0].end != p[1].i)
    {
        return None;
    }
    let type_only = items.iter().all(|v| v.typed);
    let mut default = None;
    let mut specifiers = Vec::new();
    let mut named = false;
    let mut trailing_comma = false;
    let mut suffix = "";
    let mut prefix = "";
    for v in items {
        if v.typed && !type_only && (v.head != v.first || f.at(v.head) != "{")
            || value(f, v.source) != value(f, first.source)
            || f.at(v.head) == "*"
            || v.end != skip_semi(f, v.source + 1)
        {
            return None;
        }
        if f.name(v.first) {
            if default.is_some() {
                return None;
            }
            default = Some(f.at(v.first));
        }
        if f.at(v.head) == "{" {
            named = true;
            let close = f.t[v.head].pair;
            let body = &f.src[f.t[v.head].end..f.t[close].start];
            if v.i == first.i && !body.trim().is_empty() {
                prefix = &body[..body.len() - body.trim_start().len()];
                suffix = &body[body.trim_end().len()..];
            }
            if v.i == first.i && !v.typed {
                let mut first_text = body.trim().trim_end_matches(',').to_string();
                if let Some(r) = f
                    .comments
                    .iter()
                    .rev()
                    .find(|r| r.end <= f.t[close].start && r.start > f.t[v.head].end)
                {
                    if f.src[r.end..f.t[close].start].trim().is_empty() {
                        if f.prev(close) != "," {
                            return None;
                        }
                        if f.src[r.clone()].starts_with("//") {
                            first_text.push('\n')
                        }
                        trailing_comma = true;
                    }
                }
                if !first_text.is_empty() {
                    specifiers.push(first_text)
                }
                continue;
            }
            let mut j = v.head + 1;
            let mut from = f.t[v.head].end;
            while j < close {
                let end = f.until(j, close, &[","]);
                if end == j {
                    return None;
                }
                let text = f.src[from..f.t[end].start].trim();
                let mut item = if v.typed && !type_only {
                    format!("type {text}")
                } else {
                    text.to_string()
                };
                if end + 1 == close {
                    item.push_str(f.src[f.t[end].end..f.t[close].start].trim());
                }
                if let Some(r) = f
                    .comments
                    .iter()
                    .rev()
                    .find(|r| r.start >= from && r.end <= f.t[close].start)
                {
                    if f.src[r.clone()].starts_with("//")
                        && f.src[r.end..f.t[close].start].trim().is_empty()
                        && end + 1 >= close
                    {
                        item.push('\n');
                    }
                }
                specifiers.push(item);
                from = f.t[end].end;
                j = end + 1;
            }
            if close == v.head + 1 && !body.trim().is_empty() {
                return None;
            }
        }
    }
    if type_only && default.is_some() && named {
        return None;
    }
    let mut merged = String::from(if type_only { "import type " } else { "import " });
    if let Some(s) = default {
        merged.push_str(s);
        if named {
            merged.push_str(", ")
        }
    }
    if named {
        merged.push('{');
        merged.push_str(prefix);
        for (i, s) in specifiers.iter().enumerate() {
            if i > 0 && !(i == 1 && trailing_comma) {
                merged.push(',')
            }
            merged.push_str(s);
        }
        merged.push_str(suffix);
        merged.push('}');
    }
    if default.is_some() || named {
        merged.push_str(" from ")
    }
    merged.push_str(&f.src[f.span(first.source, first.end)]);
    let mut cursor = f.t[first.end - 1].end;
    for v in &items[1..] {
        merged.push_str(f.src.get(cursor..f.t[v.i].start)?);
        cursor = f.t[v.end - 1].end;
        let rest = &f.src[cursor..];
        if rest.starts_with("\r\n") {
            cursor += 2
        } else if rest.starts_with('\n') {
            cursor += 1
        }
    }
    range.end = cursor;
    Some((range, merged))
}

// Keep the original module literal and preserve any import attributes on
// the runtime declaration only. Do not redistribute comments across imports.
fn rewrite_type_specifiers(f: &File<'_>, v: &Import) -> Option<(Range<usize>, String)> {
    let span = f.span(v.i, v.end);
    let close = f.t[v.head].pair;
    if v.typed {
        let mut text = String::new();
        let mut cursor = f.t[v.i + 1].end;
        let mut j = v.head + 1;
        while j < close {
            text.push_str(f.src.get(cursor..f.t[j].start)?);
            text.push_str("type ");
            cursor = f.t[j].start;
            j = f.until(j, close, &[","]) + 1;
        }
        text.push_str(f.src.get(cursor..span.end)?);
        return Some((f.t[v.i + 1].start..span.end, text));
    }
    if f.comments
        .iter()
        .any(|r| r.start < span.end && r.end > span.start)
    {
        return None;
    }
    let mut types = Vec::new();
    let mut values = Vec::new();
    let mut j = v.head + 1;
    while j < close {
        let stop = f.until(j, close, &[","]);
        if stop <= j {
            return None;
        }
        if f.at(j) == "type" && j + 1 < stop && f.at(j + 1) != "as" {
            types.push(&f.src[f.span(j + 1, stop)])
        } else {
            values.push(&f.src[f.span(j, stop)])
        }
        j = stop + 1;
    }
    if types.is_empty() {
        return None;
    }
    let mut text = String::new();
    if v.first != v.head || !values.is_empty() {
        text.push_str("import ");
        if v.first != v.head {
            text.push_str(f.at(v.first));
            if !values.is_empty() {
                text.push_str(", ")
            }
        }
        if !values.is_empty() {
            text.push_str("{ ");
            text.push_str(&values.join(", "));
            text.push_str(" }")
        }
        text.push_str(" from ");
        text.push_str(&f.src[f.span(v.source, v.end)]);
        text.push_str(if f.src.contains("\r\n") { "\r\n" } else { "\n" });
    }
    text.push_str("import type { ");
    text.push_str(&types.join(", "));
    text.push_str(" } from ");
    text.push_str(f.at(v.source));
    text.push(';');
    Some((span, text))
}
