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
