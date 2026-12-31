//! Owned, realm-independent classic scripts for embedders.
use crate::embed::{Ctx, Value};
use crate::{parser, snapshot, ParseError};

/// A reusable classic script prepared from source. Share it with `Arc` across
/// workers. Only parser output is retained, never JS values or inline caches.
pub struct PreparedScript {
    bytes: Vec<u8>,
    strict: bool,
}

impl PreparedScript {
    /// Parse without running any code. Returns `Ok(None)` when the encoded
    /// script exceeds the byte budget or nesting limit. The host can then
    /// execute the original source. The budget does not limit parsing itself.
    pub fn prepare(source: &str, max_bytes: usize) -> Result<Option<Self>, ParseError> {
        let (body, strict) = parser::parse_classic_script(source).map_err(|e| ParseError {
            message: e.message,
            line: e.line,
            at_eof: e.at_eof,
        })?;
        Ok(snapshot::encode_limited(&body, max_bytes).map(|bytes| Self { bytes, strict }))
    }

    /// Size of the encoded payload for host cache accounting.
    pub fn encoded_len(&self) -> usize {
        self.bytes.len()
    }

    /// Execute in the active realm without draining microtasks. An outer error
    /// means decoding failed before execution and source fallback is safe.
    /// An inner error is a JS exception and must not cause a second execution.
    pub fn run(&self, ctx: &mut Ctx) -> Result<Result<Value, Value>, String> {
        // Deferred functions retain their own backing storage after eviction.
        let body = snapshot::decode_owned(self.bytes.clone())?;
        let saved = std::mem::replace(&mut ctx.strict, self.strict);
        let result = ctx.run_program(&body);
        ctx.strict = saved;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Engine;
    use std::sync::Arc;

    #[test]
    fn fresh_realms_get_independent_bindings_and_jobs() {
        let script = Arc::new(
            PreparedScript::prepare(
                "let n = 0; function next() { return ++n; } Promise.resolve().then(next); next()",
                4096,
            )
            .unwrap()
            .unwrap(),
        );
        assert!(script.encoded_len() <= 4096);
        let workers = [script.clone(), script].map(|script| {
            std::thread::spawn(move || {
                let mut engine = Engine::new();
                assert!(matches!(script.run(engine.ctx()), Ok(Ok(Value::Num(1.0)))));
                assert!(matches!(script.run(engine.ctx()), Ok(Err(_))));
                drop(script);
                assert!(matches!(engine.eval_value("n"), Ok(Ok(Value::Num(1.0)))));
                engine.run_microtasks();
                assert!(matches!(
                    engine.eval_value("next()"),
                    Ok(Ok(Value::Num(3.0)))
                ));
            })
        });
        for worker in workers {
            worker.join().unwrap();
        }
    }

    #[test]
    fn strict_prologue_and_exception_do_not_change_caller_mode() {
        let mut engine = Engine::new();
        let ctx = engine.ctx();
        ctx.strict = false;
        let script = PreparedScript::prepare("'other'; 'use strict'; missing = 1", 4096)
            .unwrap()
            .unwrap();
        assert!(matches!(script.run(ctx), Ok(Err(_))));
        assert!(!ctx.strict);
        ctx.strict = true;
        let sloppy = PreparedScript::prepare(r#"'use\x20strict'; missing = 2"#, 4096)
            .unwrap()
            .unwrap();
        assert!(matches!(sloppy.run(ctx), Ok(Ok(Value::Num(2.0)))));
        assert!(ctx.strict);
    }

    #[test]
    fn distinguish_syntax_errors_and_budget_misses() {
        assert!(PreparedScript::prepare("let =", 4096).is_err());
        assert!(PreparedScript::prepare("let n = 1", 1).unwrap().is_none());
    }
}
