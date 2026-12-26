//! Lower only module syntax. Keep the original text for expressions, function bodies,
//! comments and literals. The parser supplies token ranges, including ASI boundaries.
use super::{decl_bound_names, parse_module_items, ImportSpec, Stmt, Tok};
use crate::modules::{body_has_tla, js_string_literal as quote};
use crate::Engine;
use std::collections::HashMap;
use std::fmt::Write;

impl Engine {
    /// Return a strict factory, its eager dependencies in source order and lazy imports.
    /// The host owns resolution, module identity and the execution cache.
    /// In automatic mode, return None for a CommonJS entry. Only actual
    /// identifiers are candidates, so comments and strings cannot select a loader.
    pub fn bundle_module(
        src: &str,
        automatic: bool,
    ) -> Result<Option<(String, Vec<String>, Vec<String>)>, String> {
        let mut ranges = Vec::new();
        let error = |e: super::ParseError| format!("{} (line {})", e.message, e.line);
        let (tokens, private) = super::module_tokens(src).map_err(error)?;
        let mut commonjs = false;
        let mut helper = String::from("__lumen");
        // Include escaped names decoded by the lexer. Avoid repeated whole-file
        // searches for adversarially long sequences of trailing dollar signs.
        for name in tokens.iter().filter_map(|t| t.kind.ident()) {
            commonjs |= matches!(
                name,
                "module" | "exports" | "require" | "__filename" | "__dirname"
            );
            if let Some(suffix) = name.strip_prefix(&helper) {
                helper.extend(suffix.chars().take_while(|c| *c == '$'));
                helper.push('$');
            }
        }
        if automatic
            && commonjs
            && !tokens
                .iter()
                .any(|t| matches!(t.kind, Tok::Keyword("import" | "export")))
        {
            return Ok(None);
        }
        // advance() moves token payloads into the AST. Save only expression
        // imports before parsing, leaving strings, regexes and comments alone.
        let mut expressions = Vec::new();
        for (i, t) in tokens.iter().enumerate() {
            if t.kind != Tok::Keyword("import")
                || (i > 0 && matches!(tokens[i - 1].kind, Tok::Punct("." | "?.")))
            {
                continue;
            }
            let rest = &tokens[i + 1..];
            let start = t.start as usize;
            if rest.len() >= 2
                && rest[0].kind == Tok::Punct(".")
                && rest[1].kind.ident() == Some("meta")
            {
                expressions.push((start, rest[1].end as usize, None));
            } else if rest.len() >= 3
                && rest[0].kind == Tok::Punct("(")
                && rest[2].kind == Tok::Punct(")")
            {
                if let Tok::Str(spec) = &rest[1].kind {
                    expressions.push((start, rest[2].end as usize, Some(spec.to_string())));
                }
            }
        }
        let mut expressions = expressions.into_iter().peekable();
        let (body, tokens) =
            parse_module_items(src, tokens, private, None, Some(&mut ranges), None, false)
                .map_err(error)?;
        let h = &helper;
        let mut deps = Vec::new();
        let mut lazy = Vec::new();
        let mut imports = String::new();
        let mut exports = String::new();
        let mut local_exports = HashMap::<String, String>::new();
        let mut stars = Vec::new();
        let mut code = String::with_capacity(src.len());
        let mut cursor = 0;
        for (stmt, range) in body.iter().zip(ranges) {
            let item = &tokens[range];
            let start = item[0].start as usize;
            let end = item.last().unwrap().end as usize;

            let mut export = |name: &str, value: &str| {
                // Star resolution compares getters. Reuse the first getter for
                // every export of this local, even across separate declarations.
                if let Some(first) = local_exports.get(value) {
                    writeln!(exports, "{h}.alias({},{});", quote(name), quote(first)).unwrap();
                } else {
                    local_exports.insert(value.to_owned(), name.to_owned());
                    writeln!(exports, "{h}.bind({},()=>{value});", quote(name)).unwrap();
                }
            };
            code.push_str(&src[cursor..start]);
            cursor = end;
            let mut first = 0;
            match stmt {
                Stmt::Import(d) => {
                    let dep = format!("{h}.deps[{}]", deps.len());
                    if d.attr_type.as_deref().is_some_and(|t| t != "json") {
                        return Err("only JSON import attributes are supported in bundles".into());
                    }
                    deps.push(d.source.to_string());
                    for spec in &d.specs {
                        match spec {
                            ImportSpec::Default(n) => {
                                writeln!(imports, "const {n}={h}.get({dep},'default');")
                            }
                            ImportSpec::Namespace(n) => writeln!(imports, "const {n}={dep};"),
                            ImportSpec::Named { imported, local } => writeln!(
                                imports,
                                "const {local}={h}.get({dep},{});",
                                quote(imported)
                            ),
                            _ => return Err("phased imports are unsupported in bundles".into()),
                        }
                        .unwrap();
                    }
                    code.push(';');
                    continue;
                }
                Stmt::ExportAll { source, exported } => {
                    let dep = format!("{h}.deps[{}]", deps.len());
                    deps.push(source.to_string());
                    if let Some(name) = exported {
                        export(name, &dep);
                    } else {
                        stars.push(dep);
                    }
                    code.push(';');
                    continue;
                }
                Stmt::ExportNamed { source, specs } => {
                    let dep = format!("{h}.deps[{}]", deps.len());
                    if let Some(s) = source {
                        deps.push(s.to_string());
                        for spec in specs {
                            writeln!(
                                exports,
                                "{h}.forward({}, {dep}, {});",
                                quote(&spec.exported),
                                quote(&spec.local)
                            )
                            .unwrap();
                        }
                    } else {
                        for spec in specs {
                            export(&spec.exported, &spec.local);
                        }
                    }
                    code.push(';');
                    continue;
                }
                Stmt::ExportDecl(inner) => {
                    let mut names = Vec::new();
                    decl_bound_names(inner, &mut names);
                    for name in names {
                        export(&name, &name);
                    }
                    first = 1;
                }
                Stmt::ExportDefault(inner) => {
                    let mut names = Vec::new();
                    decl_bound_names(inner, &mut names);
                    if let Some(name) = names.first() {
                        export("default", name);
                    } else {
                        export("default", &format!("{h}Default"));
                        write!(code, "const {h}Default=").unwrap();
                    }
                    first = 2;
                }
                _ => {}
            }
            let mut from = item[first].start as usize;
            while let Some((at, to, spec)) = expressions.next_if(|(at, _, _)| *at < end) {
                if at < from || to > end {
                    return Err("unsupported import expression boundary".into());
                }
                code.push_str(&src[from..at]);
                if let Some(spec) = spec {
                    write!(code, "{h}.lazy({})", lazy.len()).unwrap();
                    lazy.push(spec);
                } else {
                    write!(code, "{h}.meta").unwrap();
                }
                from = to;
            }
            code.push_str(&src[from..end]);
            if first == 2 {
                code.push(';');
            }
        }
        code.push_str(&src[cursor..]);
        // Explicit bindings take precedence regardless of declaration order.
        if !stars.is_empty() {
            writeln!(exports, "{h}.stars([{}]);", stars.join(",")).unwrap();
        }
        let prefix = if body_has_tla(&body) { "async " } else { "" };
        Ok(Some((
            format!("{prefix}function({h}){{\n\"use strict\";\n{exports}{h}.linked();\n{imports}{code}\n}}"),
            deps,
            lazy,
        )))
    }
}

impl Engine {
    /// Fast path for interfaces, simple aliases and single-name annotations
    /// on declarations and simple parameter lists. The caller
    /// retries the complete stripper on the original input if parsing fails.
    pub fn strip_simple_annotations(source: &str) -> Option<String> {
        let (tokens, _) = crate::lexer::tokenize_for_parser(source, false).ok()?;
        let mut out = String::with_capacity(source.len());
        let mut cursor = 0;
        let mut erase = |i: usize, last: usize| {
            let start = tokens[i].start as usize;
            out.push_str(source.get(cursor..start)?);
            cursor = tokens[last].end as usize;
            Some(())
        };
        let kind = |i: usize| tokens.get(i).map(|t| &t.kind);
        let ident = |i| kind(i).and_then(Tok::ident).is_some();
        let annotation = |i| kind(i) == Some(&Tok::Punct(":")) && ident(i + 1);
        let mut skip = 0;
        for (i, t) in tokens.iter().enumerate() {
            if i < skip {
                continue;
            }
            // The JS parser can accept "type" as a default import. Let
            // the full eraser disambiguate value and type-only clauses.
            if t.kind == Tok::Keyword("import") && kind(i + 1).and_then(Tok::ident) == Some("type")
            {
                return None;
            }
            let declaration = if t.kind == Tok::Keyword("export") {
                i + 1
            } else {
                i
            };
            let word = kind(declaration).and_then(Tok::ident);
            if word == Some("interface")
                && ident(declaration + 1)
                && kind(declaration + 2) == Some(&Tok::Punct("{"))
            {
                let mut depth = 1;
                let mut j = declaration + 3;
                while depth > 0 {
                    match kind(j)? {
                        Tok::Punct("{") => depth += 1,
                        Tok::Punct("}") => depth -= 1,
                        _ => {}
                    }
                    j += 1;
                }
                erase(i, j - 1)?;
                skip = j;
                continue;
            }
            if word == Some("type")
                && ident(declaration + 1)
                && kind(declaration + 2) == Some(&Tok::Punct("="))
                && ident(declaration + 3)
                && kind(declaration + 4) == Some(&Tok::Punct(";"))
            {
                erase(i, declaration + 4)?;
                skip = declaration + 5;
                continue;
            }
            if (matches!(t.kind, Tok::Keyword("const" | "var")) || t.kind.ident() == Some("let"))
                && ident(i + 1)
                && annotation(i + 2)
                && matches!(kind(i + 4), Some(Tok::Punct("=" | ";" | ",")))
            {
                erase(i + 2, i + 3)?;
            }
            if t.kind != Tok::Punct("(") {
                continue;
            }
            let mut j = i + 1;
            while ident(j) {
                j += 1;
                if annotation(j) {
                    j += 2;
                }
                if kind(j) != Some(&Tok::Punct(",")) {
                    break;
                }
                j += 1;
            }
            if kind(j) != Some(&Tok::Punct(")")) {
                continue;
            }
            let end = j + 1;
            let after = if annotation(end) { end + 2 } else { end };
            let function = i >= 1
                && (kind(i - 1) == Some(&Tok::Keyword("function"))
                    || (i >= 2 && ident(i - 1) && kind(i - 2) == Some(&Tok::Keyword("function"))));
            if !(function && kind(after) == Some(&Tok::Punct("{"))
                || kind(after) == Some(&Tok::Punct("=>"))
                    && (i == 0
                        || matches!(
                            kind(i - 1),
                            Some(
                                Tok::Punct("=" | "(" | "," | "[" | "=>" | ":")
                                    | Tok::Keyword("return" | "default")
                            )
                        )))
            {
                continue;
            }
            for k in i + 1..=end {
                if annotation(k) {
                    erase(k, k + 1)?;
                }
            }
        }
        out.push_str(&source[cursor..]);
        Some(out)
    }
}
