//! Collect declarations before resolving references. Closures and forward
//! references must see bindings declared later in the same lexical scope.
use super::{
    rules::{Checks, Rule},
    scan::{File, Kind},
};
use std::collections::HashMap;
use Rule::*;
#[derive(Clone, Copy, PartialEq, Eq)]
enum Binding {
    Let,
    Const,
    Var,
    Parameter,
    Function,
    Class,
    Import,
    Catch,
    Type,
}
struct Decl {
    name: usize,
    kind: Binding,
    last_write: Option<usize>,
    uninitialized: bool,
    exported: bool,
    can_fix: bool,
    reads: usize,
    recursive_reads: usize,
    writes: usize,
    scope: usize,
}
#[derive(Default)]
struct Scope {
    parent: usize,
    function: bool,
    end: usize,
}
pub(super) struct Index<'a> {
    map: HashMap<(usize, &'a str), usize>,
    defs: Vec<Decl>,
    marked: Vec<bool>,
    scopes: Vec<Scope>,
    owner: Vec<usize>,
}
impl<'a> Index<'a> {
    fn declare(&mut self, f: &File<'a>, name: usize, kind: Binding, scope: usize, exported: bool) {
        if !f.name(name)
            || self.marked[name]
            || matches!(f.at(name),"this"|"as"|"type" if kind==Binding::Import&&f.at(name+1)!=",")
        {
            return;
        }
        self.marked[name] = true;
        let existing = self.map.insert((scope, f.at(name)), self.defs.len());
        if let Some(id) = existing {
            self.defs[id].exported = true
        }
        self.defs.push(Decl {
            name,
            kind,
            scope,
            exported,
            can_fix: false,
            last_write: None,
            uninitialized: false,
            reads: 0,
            recursive_reads: 0,
            writes: 0,
        });
    }
    pub(super) fn definition(&self, i: usize, name: &str) -> Option<usize> {
        self.lookup(self.owner[i], name)
            .map(|id| self.defs[id].name)
    }
    pub(super) fn global(&self, i: usize, name: &str) -> bool {
        !self.marked[i] && self.lookup(self.owner[i], name).is_none()
    }
    pub(super) fn function_end(&self, i: usize) -> Option<usize> {
        let mut scope = self.owner[i];
        while scope != 0 {
            let s = &self.scopes[scope];
            if s.function {
                return Some(s.end);
            }
            scope = s.parent
        }
        None
    }
    fn lookup(&self, mut scope: usize, name: &str) -> Option<usize> {
        loop {
            if let Some(&v) = self.map.get(&(scope, name)) {
                return Some(v);
            }
            if scope == 0 {
                return None;
            }
            scope = self.scopes[scope].parent;
        }
    }
    fn scope(&mut self, parent: usize, end: usize, function: bool) -> usize {
        let id = self.scopes.len();
        self.scopes.push(Scope {
            parent,
            end,
            function,
        });
        id
    }
    fn build(f: &File<'a>) -> Self {
        let n = f.t.len();
        let mut ix = Self {
            map: HashMap::new(),
            defs: Vec::new(),
            marked: vec![false; n],
            scopes: vec![Scope {
                end: n,
                function: true,
                parent: 0,
            }],
            owner: vec![0; n],
        };
        let mut current = 0;
        let mut functions = HashMap::new();
        for i in 0..n {
            while current != 0 && ix.scopes[current].end <= i {
                current = ix.scopes[current].parent
            }
            ix.owner[i] = current;
            let s = f.at(i);
            let a = f.at(i + 1);
            let p = f.prev(i);
            if f.t[i].kind != Kind::Name && f.t[i].kind != Kind::Op {
                continue;
            }
            if f.name(i) && f.property(i) {
                continue;
            }
            let export = p == "export"
                || matches!(p, "default" | "async" | "declare")
                    && f.at(i.wrapping_sub(2)) == "export";
            match s {
                "for" if a == "(" || a == "await" && f.at(i + 2) == "(" => {
                    let body = f.after(i + 1 + usize::from(a == "await"));
                    let end = if f.at(body) == "{" {
                        f.after(body)
                    } else {
                        f.until(body, n, &[";", "}"]) + 1
                    };
                    current = ix.scope(current, end, false)
                }
                "{" => {
                    let params = functions.remove(&i);
                    current = ix.scope(current, f.t[i].pair, params.is_some() && p != "catch");
                    if let Some((start, end, kind)) = params {
                        ix.params(f, current, start, end, kind)
                    }
                }
                "function" | "class" => {
                    let k = i + 1 + usize::from(a == "*");
                    if f.name(k) && f.at(k) != "extends" {
                        ix.declare(
                            f,
                            k,
                            if s == "function" {
                                Binding::Function
                            } else {
                                Binding::Class
                            },
                            current,
                            export
                                || matches!(
                                    p,
                                    "=" | "(" | ":" | "," | "default" | "return" | "yield" | "=>"
                                ),
                        )
                    }
                }
                "(" => {
                    let end = f.t[i].pair;
                    let mut body = end + 1;
                    if f.ts
                        && f.at(body) == ":"
                        && matches!(f.at(i.wrapping_sub(2)), "function" | "*")
                    {
                        body = f.until(body + 1, n, &["{", ";", "=>"])
                    }
                    if f.at(body) == "{"
                        && !matches!(
                            p,
                            "if" | "switch" | "for" | "while" | "with" | "await" | "extends"
                        )
                    {
                        functions.insert(
                            body,
                            (
                                i + 1,
                                end,
                                if p == "catch" {
                                    Binding::Catch
                                } else {
                                    Binding::Parameter
                                },
                            ),
                        );
                    }
                }
                "=>" if i != 0 => {
                    let (start, end) = if p == ")" {
                        (f.t[i - 1].pair + 1, i - 1)
                    } else {
                        (i - 1, i)
                    };
                    if a == "{" {
                        functions.insert(i + 1, (start, end, Binding::Parameter));
                    } else {
                        let stop = f.until(i + 1, n, &[";", ",", ")", "}", "]"]);
                        current = ix.scope(current, stop, true);
                        ix.params(f, current, start, end, Binding::Parameter)
                    }
                }
                "import" if f.name(i + 1) || matches!(a, "{" | "*") => {
                    let mut j = i + 1;
                    while j < n && !matches!(f.at(j), "from" | ";") && f.t[j].kind != Kind::String {
                        if f.name(j) && f.at(j + 1) != "as" && !matches!(f.at(j), "type" | "as") {
                            ix.declare(f, j, Binding::Import, current, false)
                        }
                        if f.at(j + 1) == "as" {
                            ix.marked[j] = true
                        }
                        j += 1;
                    }
                }
                "type" | "interface" | "enum" | "module" | "namespace"
                    if f.ts && f.name(i + 1) && p != "import" && p != "{" =>
                {
                    ix.declare(f, i + 1, Binding::Type, current, export)
                }
                "let" | "const" | "var" if !matches!(p, "as" | "." | "?.") && a != "enum" => {
                    let kind = match s {
                        "const" => Binding::Const,
                        "var" => Binding::Var,
                        _ => Binding::Let,
                    };
                    let mut scope = current;
                    if kind == Binding::Var {
                        while !ix.scopes[scope].function {
                            scope = ix.scopes[scope].parent
                        }
                    }
                    let mut j = i + 1;
                    loop {
                        if matches!(f.at(j), "[" | "{") {
                            let end = f.t[j].pair;
                            ix.params(f, scope, j + 1, end, kind);
                            if export {
                                for d in ix.defs.iter_mut().rev().take_while(|d| d.name > j) {
                                    d.exported = true
                                }
                            }
                        } else if f.name(j) {
                            ix.declare(f, j, kind, scope, export)
                        } else {
                            break;
                        }
                        let mut k = f.after(j);
                        if f.ts && f.at(k) == ":" {
                            k = f.until(k + 1, n, &["=", ";", ",", ")", "}"])
                        }
                        let init = f.at(k) == "=";
                        let mut stop = k;
                        while stop < n && !matches!(f.at(stop), ";" | "," | ")" | "}" | "]") {
                            if f.newline(stop)
                                && matches!(
                                    f.at(stop),
                                    "export"
                                        | "const"
                                        | "return"
                                        | "let"
                                        | "var"
                                        | "function"
                                        | "class"
                                        | "import"
                                        | "throw"
                                        | "if"
                                )
                            {
                                break;
                            }
                            stop = f.after(stop)
                        }
                        if let Some(d) = ix.defs.last_mut().filter(|d| d.name == j) {
                            d.uninitialized = !init && f.at(k) == ";";
                            d.can_fix = init
                                && kind == Binding::Let
                                && j == i + 1
                                && f.at(stop) != ","
                                && p != "("
                                && f.at(i + 2) == "=";
                        }
                        if f.at(stop) != "," {
                            break;
                        }
                        j = stop + 1
                    }
                }
                _ => {}
            }
        }
        ix
    }
    fn params(&mut self, f: &File<'a>, scope: usize, mut i: usize, end: usize, kind: Binding) {
        while i < end {
            if f.at(i) == "..." {
                i += 1
            }
            if f.at(i + 1) == ":"
                && (matches!(kind, Binding::Var | Binding::Const | Binding::Let)
                    || f.at(f.t[i].parent as usize) == "{")
            {
                i += 2
            }
            let start = i;
            if f.ts && kind == Binding::Parameter {
                while i + 1 < end
                    && matches!(
                        f.at(i),
                        "private" | "protected" | "public" | "readonly" | "override"
                    )
                    && f.name(i + 1)
                {
                    i += 1
                }
            }
            if f.name(i) {
                self.declare(f, i, kind, scope, start != i)
            } else if matches!(f.at(i), "{" | "[") && f.t[i].pair < end {
                self.params(f, scope, i + 1, f.t[i].pair, kind)
            }
            i = f.until(i, end, &[","]) + 1
        }
    }
}
impl Checks<'_, '_> {
    pub fn bindings(&mut self) -> super::Result<()> {
        let f = self.f;
        let mut ix = Index::build(f);
        if !f.ts && self.level(GetterReturn) > 0 {
            for (i, t) in f.t.iter().enumerate() {
                if matches!(t.kind, Kind::Name | Kind::String)
                    && f.at(i).trim_matches(['\'', '"']) == "get"
                    && matches!(f.at(i + 1), ":" | "(" | "]")
                {
                    self.descriptor_getter(i, &ix)
                }
            }
        }

        let param_patterns = self
            .opts
            .native
            .param_patterns
            .iter()
            .map(|pat| lumen_host::TextPattern::new(pat))
            .collect::<super::Result<Vec<_>>>()?;
        // Assignment patterns and direct eval can write bindings outside
        // simple identifier assignments. Suppress declaration edits when
        // static write tracking would be incomplete.
        let mut dynamic = f.src.contains("\\u");
        if self.level(PreferConst) != 0 {
            for (i, t) in f.t.iter().enumerate() {
                if matches!(f.at(i), ")" | "]" | "}")
                    && matches!(f.at(i + 1), "=" | "of" | "in")
                    && !matches!(f.prev(t.pair), "const" | "let" | "var")
                {
                    dynamic = true
                }
                if matches!(f.at(i), "of" | "in") && f.at(i.wrapping_sub(2)) == "(" {
                    dynamic = true
                }
            }
        }
        for (i, t) in f.t.iter().enumerate() {
            if !matches!(t.kind, Kind::Name | Kind::Tag) || ix.marked[i] || f.property(i) {
                continue;
            }
            let name = f.at(i);
            if name == "eval" && f.at(i + 1) == "(" {
                dynamic = true
            }
            if t.kind == Kind::Tag && f.prev(i) != "<" {
                continue;
            }
            if matches!(
                name,
                "const"
                    | "var"
                    | "let"
                    | "return"
                    | "if"
                    | "function"
                    | "new"
                    | "export"
                    | "import"
                    | "else"
                    | "null"
                    | "true"
                    | "false"
                    | "this"
            ) {
                continue;
            }
            let Some(id) = ix.lookup(ix.owner[i], name) else {
                if self.level(Undef) != 0 && self.unbound(i) {
                    self.emit(Undef, t.range(), format!("'{name}' is not defined."), None)
                }
                if name == "Object"
                    && (f.at(i + 1) == "(" && f.at(i + 2) == ")"
                        || f.prev(i) == "new" && !matches!(f.at(i + 1), "." | "[" | "("))
                {
                    let start = i - usize::from(f.prev(i) == "new");
                    let end = if f.at(i + 1) == "(" { i + 3 } else { i + 1 };
                    self.warn(NewObject, f.span(start, end))
                }
                if matches!(name, "NaN" | "Number") {
                    self.nan_use(i)
                }
                if self.level(Radix) > 0 && matches!(name, "parseInt" | "Number") {
                    self.radix(i, &ix)
                }
                if name == "Boolean" {
                    self.boolean_cast(i)
                }
                if name == "console" {
                    self.console(i)
                }
                if matches!(name, "Math" | "JSON" | "Reflect" | "Atomics" | "Intl")
                    && f.at(i + 1) == "("
                {
                    let start = i - usize::from(f.prev(i) == "new");
                    self.emit(
                        ObjCalls,
                        f.span(start, f.after(i + 1)),
                        format!("`{name}` is not a function and cannot be called"),
                        None,
                    )
                }
                if matches!(
                    name,
                    "undefined"
                        | "NaN"
                        | "Infinity"
                        | "Object"
                        | "Math"
                        | "JSON"
                        | "Array"
                        | "String"
                        | "Number"
                        | "Promise"
                        | "Reflect"
                        | "RegExp"
                        | "Symbol"
                        | "Date"
                        | "BigInt"
                        | "Map"
                        | "Set"
                ) && matches!(f.at(i + 1), "=" | "++" | "--")
                    && !matches!(f.prev(i), "{" | "," | ":" | "as")
                {
                    self.emit(
                        GlobalAssign,
                        t.range(),
                        format!("Read-only global '{name}' should not be modified."),
                        None,
                    )
                }
                continue;
            };
            let d = &mut ix.defs[id];
            let after = f.at(i + 1);
            let parent = t.parent as usize;
            let pattern_write = matches!(f.at(parent), "[" | "{")
                && matches!(f.at(f.after(parent)), "=" | "of" | "in")
                && (matches!(f.prev(parent), "" | "(" | ";" | "{" | "}" | "," | "=")
                    || f.newline(parent))
                && matches!(f.prev(i), "[" | "{" | "," | ":" | "...")
                && !matches!(after, "." | "[");
            let for_target = |k| {
                matches!(f.at(k), "of" | "in")
                    && f.at(parent) == "("
                    && f.prev(parent) == "for"
                    && f.prev(i) == "("
            };
            if d.kind == Binding::Parameter
                && self.opts.native.param_props
                && (matches!(after, "." | "[" | "?.")
                    || f.at(parent) == "("
                        && matches!(f.prev(i), "?" | ":")
                        && matches!(after, ":" | ")")
                        && matches!(f.at(f.after(parent)), "." | "["))
            {
                let mut j = if matches!(after, ":" | ")") {
                    f.after(parent)
                } else {
                    i + 1
                };
                while j < f.t.len() {
                    if let Some((_, end)) = f.member(j) {
                        j = end
                    } else if f.at(j) == "["
                        || f.at(j) == "(" && matches!(f.at(f.after(j)), "." | "[")
                    {
                        j = f.after(j)
                    } else {
                        break;
                    }
                }
                let write = matches!(
                    f.at(j),
                    "=" | "+="
                        | "-="
                        | "*="
                        | "/="
                        | "%="
                        | "&="
                        | "|="
                        | "^="
                        | "**="
                        | "&&="
                        | "||="
                        | "??="
                        | "<<="
                        | ">>="
                        | ">>>="
                        | "++"
                        | "--"
                ) || matches!(f.prev(i), "++" | "--" | "delete")
                    || for_target(j)
                    || matches!(f.at(parent), "[" | "{")
                        && !matches!(f.prev(parent), "]" | ")")
                        && !(parent > 0 && f.name(parent - 1))
                        && matches!(f.at(f.after(parent)), "=" | "of" | "in")
                        && matches!(f.at(j), "," | "}" | "]");
                if write && !self.opts.native.param_names.iter().any(|key| key == name) {
                    let mut ignore = false;
                    for re in &param_patterns {
                        if re.is_match(name)? {
                            ignore = true;
                            break;
                        }
                    }
                    if !ignore {
                        self.emit(
                            ParameterAssign,
                            t.range(),
                            format!("Assignment to property of function parameter '{name}'."),
                            None,
                        )
                    }
                }
            }
            let assign = pattern_write
                || for_target(i + 1)
                || matches!(
                    after,
                    "=" | "+="
                        | "-="
                        | "*="
                        | "/="
                        | "%="
                        | "&="
                        | "|="
                        | "^="
                        | "**="
                        | "&&="
                        | "||="
                        | "??="
                        | "<<="
                        | ">>="
                        | ">>>="
                        | "++"
                        | "--"
                )
                || matches!(f.prev(i), "++" | "--") && !matches!(after, "." | "[" | "?.");
            if assign {
                d.writes += 1;
                d.last_write = Some(i);
                let rule = match d.kind {
                    Binding::Catch => Some(CatchAssign),
                    Binding::Const => Some(ConstAssign),
                    Binding::Function => Some(FnAssign),
                    Binding::Class => Some(ClassAssign),
                    Binding::Parameter => Some(ParameterAssign),
                    Binding::Import => Some(ImportAssign),
                    _ => None,
                };
                match rule {
                    Some(r @ (CatchAssign | ImportAssign)) => self.one(r, i),
                    Some(ParameterAssign) if self.level(ParameterAssign) != 0 => self.emit(
                        ParameterAssign,
                        t.range(),
                        format!("Assignment to function parameter '{name}'."),
                        None,
                    ),
                    Some(FnAssign) => self.emit(
                        FnAssign,
                        t.range(),
                        format!("'{name}' is a function."),
                        None,
                    ),
                    Some(r @ (ClassAssign | ConstAssign)) => self.pair(
                        r,
                        f.t[d.name].range(),
                        t.range(),
                        if r == ClassAssign {
                            format!("Unexpected re-assignment of class {name}")
                        } else {
                            format!("Unexpected re-assignment of `const` variable {name}.")
                        },
                    ),
                    _ => {}
                }
            }
            let discarded = (matches!(after, "++" | "--")
                && matches!(f.at(i + 2), ";" | "}" | "")
                && matches!(f.prev(i), ";" | "{" | "}" | "")
                || matches!(f.prev(i), "++" | "--")
                    && matches!(after, ";" | "}" | "")
                    && matches!(f.at(i.wrapping_sub(2)), ";" | "{" | "}" | ""))
                && !f
                    .t
                    .get(i.wrapping_sub(3))
                    .is_some_and(|tok| tok.kind == Kind::Text);
            if !discarded
                && !pattern_write
                && (!assign || after != "=")
                && !(f.prev(i) == "="
                    && matches!(f.at(i.wrapping_sub(3)), "" | "{" | "}" | ";")
                    && f.at(i.wrapping_sub(2)) == name
                    && matches!(after, ";" | "}" | ""))
            {
                if d.kind == Binding::Parameter
                    && matches!(f.prev(i), "(" | ",")
                    && matches!(after, "," | ")")
                    && f.at(parent) == "("
                {
                    let params = f.t[d.name].parent as usize;
                    if f.at(params) == "("
                        && params >= 2
                        && f.at(params - 2) == "function"
                        && f.prev(params) == f.prev(parent)
                        && !f.property(parent.saturating_sub(1))
                    {
                        d.recursive_reads += 1
                    }
                }
                d.reads += 1
            }
        }
        if !self.opts.native.typeof_string
            && self
                .out
                .iter()
                .any(|d| d.rule.as_deref() == Some(Typeof.name()))
        {
            self.out.retain(|d| {
                if d.rule.as_deref() != Some(Typeof.name())
                    || &f.src[d.range.clone()] != "undefined"
                {
                    return true;
                }
                let k = f.t.partition_point(|t| t.start < d.range.start);
                k >= f.t.len() || ix.global(k, "undefined")
            })
        }
        if self.opts.levels[MaxClasses as usize..=NumericLiterals as usize]
            .iter()
            .any(|v| matches!(v, Some(1 | 2)))
        {
            self.file_rules(&ix)?
        }
        if self.opts.levels[DynamicDelete as usize..=EmptyInterface as usize]
            .iter()
            .any(|v| matches!(v, Some(1 | 2)))
        {
            self.typescript(&ix)?;
        }
        if self.opts.levels[PropJsx as usize..=SyncScript as usize]
            .iter()
            .any(|v| matches!(v, Some(1 | 2)))
        {
            self.frameworks(&ix)
        }
        if self.level(Shorthand) > 0 {
            self.check_objects()?
        }
        if self.level(NoDuplicateImports) > 0
            || self.opts.levels[ImportTypes as usize..=Unambiguous as usize]
                .iter()
                .any(|v| matches!(v, Some(1 | 2)))
        {
            self.import_checks(&ix)
        }
        if self.opts.levels[CallbackReturn as usize..=TopAwait as usize]
            .iter()
            .any(|v| matches!(v, Some(1 | 2)))
        {
            self.node_checks(&ix);
            if self.level(HandleErr) != 0 {
                let pattern = self.opts.native.err_name.as_deref().unwrap_or("err");
                let regex = pattern
                    .starts_with('^')
                    .then(|| lumen_host::TextPattern::new(pattern))
                    .transpose()?;
                for d in &ix.defs {
                    if d.kind != Binding::Parameter
                        || d.reads + d.writes != 0
                        || !(f.prev(d.name) == "(" || f.at(d.name + 1) == "=>")
                    {
                        continue;
                    }
                    let name = f.at(d.name);
                    if match &regex {
                        Some(r) => r.is_match(name)?,
                        None => name == pattern,
                    } {
                        self.one(HandleErr, d.name)
                    }
                }
            }
        }
        if self.opts.levels[AlwaysReturn as usize..=ValidParams as usize]
            .iter()
            .any(|v| matches!(v, Some(1 | 2)))
        {
            self.promise_checks(&ix)?;
        }
        if self.opts.levels[ApproxConstant as usize..=ExportThis as usize]
            .iter()
            .any(|v| matches!(v, Some(1 | 2)))
        {
            self.oxc_checks(&ix)
        }
        if self.level(TestOnly) > 0
            || self.level(SkipTest) > 0
            || self.opts.levels[JAlias as usize..=VWarnTodo as usize]
                .iter()
                .any(|v| matches!(v, Some(1 | 2)))
        {
            self.test_suites(&ix)
        }
        let cfg = &self.opts.native.unused;
        let compile =
            |s: &Option<String>| s.as_deref().map(lumen_host::TextPattern::new).transpose();
        let vars = compile(&cfg.vars)?;
        let params = compile(&cfg.params)?;
        let caught = compile(&cfg.caught)?;
        let mut used_param = None;
        for d in ix.defs.iter().rev() {
            let name = f.at(d.name);
            let span = f.t[d.name].range();
            if matches!(
                name,
                "undefined" | "NaN" | "Infinity" | "arguments" | "eval"
            ) {
                self.emit(
                    Shadow,
                    span.clone(),
                    format!("Shadowing of global properties such as `{name}` is not allowed."),
                    None,
                )
            }
            if d.kind == Binding::Parameter && d.reads > 0 {
                if d.reads == d.recursive_reads && d.writes == 0 {
                    self.emit(
                        Recursive,
                        span.clone(),
                        format!("Parameter `{name}` is only used in recursive calls"),
                        None,
                    )
                }
                used_param = Some(d.scope)
            }
            let mut ignore = d.exported
                || d.kind == Binding::Parameter
                    && (cfg.args == "none" || cfg.args != "all" && used_param == Some(d.scope))
                || d.kind == Binding::Catch && cfg.skip_catch
                || cfg.local && d.scope == 0;
            if !ignore && d.reads == 0 {
                let pattern = match d.kind {
                    Binding::Parameter => &params,
                    Binding::Catch => &caught,
                    _ => &vars,
                };
                ignore = if let Some(re) = pattern {
                    re.is_match(name)?
                } else {
                    d.kind != Binding::Catch && name.starts_with('_')
                }
            }
            if d.reads != 0 && d.uninitialized && d.writes == 0 && !d.exported {
                self.emit(
                    Unassigned,
                    span.clone(),
                    format!("'{name}' is always 'undefined' because it's never assigned."),
                    None,
                )
            }
            if d.reads == 0 && !ignore && self.level(Unused) != 0 {
                let message=match d.kind{
                    Binding::Type=>{
                        let kind=match f.prev(d.name){"interface"=>"Interface","type"=>"Type alias","enum"=>"Enum",_=>"Variable"};
                        format!("{kind} '{name}' is declared but never used.")
                    }
                    Binding::Catch=>format!("Catch parameter '{name}' is caught but never used."),
                    Binding::Function=>format!("Function '{name}' is declared but never used."),
                    Binding::Parameter=>format!("Parameter '{name}' is declared but never used. Unused parameters should start with a '_'."),
                    Binding::Import=>format!("Identifier '{name}' is imported but never used."),
                    _ if d.writes>0=>format!("Variable '{name}' is assigned a value but never used. Unused variables should start with a '_'."),
                    _=>format!("Variable '{name}' is declared but never used. Unused variables should start with a '_'.")
                };
                let message = match d.kind {
                    Binding::Parameter if cfg.params.is_some() => message.replace(
                        "start with a '_'",
                        &format!("match /{}/", cfg.params.as_deref().unwrap()),
                    ),
                    Binding::Let | Binding::Const | Binding::Var if cfg.vars.is_some() => message
                        .replace(
                            "start with a '_'",
                            &format!("match /{}/", cfg.vars.as_deref().unwrap()),
                        ),
                    _ => message,
                };
                if let Some(last) = d.last_write.filter(|_| d.kind != Binding::Import) {
                    self.pair(Unused, span.clone(), f.t[last].range(), message)
                } else {
                    self.emit(Unused, span.clone(), message, None)
                }
            }
            if d.can_fix && !dynamic && d.writes == 0 && self.level(PreferConst) != 0 {
                self.emit(
                    PreferConst,
                    span,
                    format!("'{name}' is never reassigned. Use 'const' instead."),
                    Some((f.t[d.name - 1].range(), "const")),
                )
            }
        }
        Ok(())
    }

    fn unbound(&self, i: usize) -> bool {
        let f = self.f;
        let key = f.at(i);
        let cfg = &self.opts.native;
        if f.ts
            || f.prev(i) == "typeof" && !cfg.typeof_undef
            || matches!(f.prev(i), "break" | "continue" | "as")
            || f.at(i + 1) == ":"
            || f.at(i + 1) == "(" && f.at(f.after(i + 1)) == "{"
            || f.t[i].kind == Kind::Tag && key.starts_with(|c: char| c.is_ascii_lowercase())
        {
            return false;
        }
        if let Some(on) = cfg.globals.get(key) {
            return !on;
        }
        let env = |name: &str| cfg.env.get(name).copied().unwrap_or(false);
        if matches!(
            key,
            "console"
                | "setTimeout"
                | "clearTimeout"
                | "setInterval"
                | "clearInterval"
                | "fetch"
                | "URL"
                | "performance"
                | "TextDecoder"
                | "TextEncoder"
                | "queueMicrotask"
                | "atob"
                | "btoa"
                | "URLSearchParams"
                | "AbortController"
        ) && (env("browser") || env("node") || env("worker"))
        {
            return false;
        }
        if env("browser")
            && matches!(
                key,
                "window"
                    | "document"
                    | "alert"
                    | "confirm"
                    | "prompt"
                    | "navigator"
                    | "location"
                    | "history"
                    | "localStorage"
                    | "sessionStorage"
                    | "self"
                    | "Element"
                    | "HTMLElement"
                    | "Event"
                    | "EventTarget"
                    | "requestAnimationFrame"
                    | "cancelAnimationFrame"
                    | "XMLHttpRequest"
                    | "WebSocket"
            )
        {
            return false;
        }
        if (env("node") || env("commonjs"))
            && matches!(
                key,
                "process"
                    | "require"
                    | "module"
                    | "exports"
                    | "Buffer"
                    | "global"
                    | "__dirname"
                    | "__filename"
                    | "setImmediate"
                    | "clearImmediate"
            )
        {
            return false;
        }
        if (env("jest") || env("vitest") || env("mocha"))
            && matches!(
                key,
                "expect"
                    | "describe"
                    | "it"
                    | "test"
                    | "jest"
                    | "vi"
                    | "beforeEach"
                    | "afterEach"
                    | "beforeAll"
                    | "afterAll"
            )
        {
            return false;
        }
        !matches!(
            key,
            "async"
                | "await"
                | "break"
                | "case"
                | "catch"
                | "continue"
                | "debugger"
                | "default"
                | "delete"
                | "do"
                | "extends"
                | "finally"
                | "for"
                | "from"
                | "in"
                | "instanceof"
                | "of"
                | "static"
                | "super"
                | "switch"
                | "throw"
                | "try"
                | "typeof"
                | "void"
                | "while"
                | "with"
                | "yield"
                | "get"
                | "set"
                | "as"
                | "arguments"
                | "globalThis"
                | "Infinity"
                | "NaN"
                | "undefined"
                | "eval"
                | "parseInt"
                | "parseFloat"
                | "isNaN"
                | "isFinite"
                | "decodeURI"
                | "decodeURIComponent"
                | "encodeURI"
                | "encodeURIComponent"
                | "escape"
                | "unescape"
                | "Array"
                | "ArrayBuffer"
                | "Atomics"
                | "BigInt"
                | "BigInt64Array"
                | "BigUint64Array"
                | "Boolean"
                | "DataView"
                | "Date"
                | "Error"
                | "AggregateError"
                | "EvalError"
                | "FinalizationRegistry"
                | "Float16Array"
                | "Float32Array"
                | "Float64Array"
                | "Function"
                | "Int8Array"
                | "Int16Array"
                | "Int32Array"
                | "Intl"
                | "JSON"
                | "Map"
                | "Math"
                | "Number"
                | "Object"
                | "Promise"
                | "Proxy"
                | "RangeError"
                | "ReferenceError"
                | "Reflect"
                | "RegExp"
                | "Set"
                | "SharedArrayBuffer"
                | "String"
                | "Symbol"
                | "SyntaxError"
                | "TypeError"
                | "URIError"
                | "Uint8Array"
                | "Uint8ClampedArray"
                | "Uint16Array"
                | "Uint32Array"
                | "WeakMap"
                | "WeakRef"
                | "WeakSet"
        )
    }
}
