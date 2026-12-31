//! Large generated scripts often contain independent function declarations.
//! Split speculatively at line starts. Validate every part with the ordinary
//! parser. No AST, Rc or engine state crosses thread boundaries.
use super::{CompileCache, Locations, Path, Stmt, MAX_ENTRY};
use crate::snapshot::bundle::{encode_part, join_parts, Image};
use std::thread;

const MIN_PART: usize = 32 * 1024;
const MAX_SOURCE: usize = 2 * 1024 * 1024;

impl CompileCache {
    pub(super) fn build_bundle(
        &self,
        path: &Path,
        source: &str,
        mut locations: Option<&mut Locations>,
    ) -> Option<Vec<Stmt>> {
        if !(3 * MIN_PART..=MAX_SOURCE).contains(&source.len())
            || !source.starts_with("function ")
            || locations
                .as_ref()
                .is_some_and(|l| l.file.prefix != 0 || !l.offsets.is_empty())
        {
            return None;
        }
        let workers = thread::available_parallelism().map_or(1, |n| n.get().min(4));
        let located = locations.is_some();
        let image = bundle(source, located, workers)?;
        // Decode and validate before publishing. Failed attempts never
        // change the caller's locations or leave an incomplete entry.
        let mut local = locations.as_ref().map(|l| Locations::nested(&l.file));
        let body = image.decode(source, local.as_mut())?;
        self.publish(path, source, false, located, &image.bytes);
        if let (Some(dst), Some(loc)) = (locations.as_mut(), local) {
            dst.offsets = loc.offsets;
        }
        Some(body)
    }
}

fn bundle(source: &str, located: bool, workers: usize) -> Option<Image> {
    // Rebinding undefined changes how the entire script parses. Escapes
    // could spell it indirectly. Modules and directive prologues never
    // enter here. Each part must start with an ordinary declaration.
    if source.contains("undefined") || source.contains('\\') {
        return None;
    }
    // On one CPU, recycle the working set of short-lived tokens and
    // parsed trees in small batches. Bound prefix copies on larger inputs.
    debug_assert!((1..=4).contains(&workers));
    // A file can end with a long block of calls. Keep that suffix on
    // the final worker instead of looking for declarations within it.
    let extent = source.rfind("\nfunction ")?;
    if extent < source.len() / 2 {
        return None;
    }
    let count = if workers == 1 {
        source.len().div_ceil(12 * 1024).min(16)
    } else {
        workers.min(source.len() / MIN_PART)
    };
    let mut parts = Vec::with_capacity(count);
    let mut start = 0;
    for i in 1..count {
        let mut target = i * extent / count;
        while !source.is_char_boundary(target) {
            target += 1;
        }
        let split = target + source[target..].find("\nfunction ")? + 1;
        if split <= start || source.len() - split < MIN_PART / 8 {
            return None;
        }
        parts.push((start, split));
        start = split;
    }
    parts.push((start, source.len()));
    let limit = MAX_ENTRY - 25 - source.len();
    let compile = |(start, end): (usize, usize)| {
        let prefix = &source[..end];
        let mut loc = located.then(|| Locations::new("", prefix, 0, end));
        let body = crate::parser::parse_declarations(prefix, start, loc.as_mut())?;
        // Only var-scoped declarations can safely cross boundaries.
        // Permit calls and var initializers after the last group. Reject
        // lexical declarations, whose duplicate checks span the script.
        if !matches!(body.first(), Some(Stmt::FuncDecl(_)))
            || !body.iter().all(|s| {
                matches!(s, Stmt::FuncDecl(_))
                    || (end == source.len()
                        && matches!(
                            s,
                            Stmt::Expr(_)
                                | Stmt::VarDecl {
                                    kind: crate::ast::DeclKind::Var,
                                    ..
                                }
                        ))
            })
        {
            return None;
        }
        encode_part(&body, prefix, loc, limit / count)
    };
    if workers == 1 {
        return join_parts(
            parts.into_iter().map(compile).collect::<Option<Vec<_>>>()?,
            located,
            limit,
        );
    }
    thread::scope(|scope| {
        let mut jobs = Vec::new();
        for part in parts.iter().copied().skip(1) {
            let job = thread::Builder::new()
                .stack_size(32 << 20)
                .spawn_scoped(scope, move || compile(part))
                .ok()?;
            jobs.push(job);
        }
        let first = compile(parts[0]);
        // Join even after a part declines the fast path.
        let rest: Vec<_> = jobs
            .into_iter()
            .map(|job| job.join().ok().flatten())
            .collect();
        let parts = std::iter::once(first)
            .chain(rest)
            .collect::<Option<Vec<_>>>()?;
        join_parts(parts, located, limit)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{parser, snapshot};

    #[test]
    fn split_and_whole_script_produce_identical_images() {
        let mut source = (0..1280).map(|i| format!(
            "function fn{i}(a,n,p){{var s={i}; for(var i=0;i<n;i++) s+=a[i]; p.x+=s; return p.x;}}\r\n"
        )).collect::<String>();
        source.push_str("function outer(x){ function inner(){return x + 'λ';} return inner(); }\nfunction last(p){return p\n.x + fn1([2],1,p)}\nvar p={x:1}; last(p);");
        for located in [false, true] {
            let make_locations =
                || located.then(|| Locations::new("source.js", &source, 0, source.len()));
            let mut loc = make_locations();
            let body = parser::parse_script_with_locations(
                &source,
                false,
                false,
                false,
                &[],
                loc.as_mut(),
            )
            .ok()
            .unwrap();
            let reference =
                snapshot::encode_cache(&body, MAX_ENTRY, loc.as_ref(), &source).unwrap();
            for workers in [1, 3] {
                let image = bundle(&source, located, workers).unwrap();
                assert!(&**image.bytes == reference.as_slice());
                let mut fresh = make_locations();
                let restored = image.decode(&source, fresh.as_mut()).unwrap();
                assert_eq!(
                    loc.as_ref().map(|l| &l.offsets),
                    fresh.as_ref().map(|l| &l.offsets)
                );
                assert_eq!(body.len(), restored.len());
                let Stmt::FuncDecl(f) = &restored[1280] else {
                    panic!()
                };
                let Stmt::FuncDecl(inner) = &f.body[0] else {
                    panic!()
                };
                assert_eq!(
                    inner.source.as_deref(),
                    Some("function inner(){return x + 'λ';}")
                );
                assert_eq!(inner.body.len(), 1);
                let mut engine = crate::Engine::new();
                assert_eq!(
                    engine
                        .interp
                        .run_program(&restored)
                        .ok()
                        .unwrap()
                        .as_num_opt(),
                    Some(5.0)
                );
            }
        }
    }

    #[test]
    fn cross_group_syntax_and_name_conflicts_require_a_whole_parse() {
        let declarations = "function f(){return 1;}\n".repeat(4500);
        for tail in ["let f;", "var undefined;", "var \\u0078;", "function bad("] {
            let src = format!("{declarations}{tail}");
            assert!(bundle(&src, false, 2).is_none());
        }
        let nested = format!("function top(){{\n{declarations}}}");
        assert!(bundle(&nested, false, 2).is_none());
    }
}
