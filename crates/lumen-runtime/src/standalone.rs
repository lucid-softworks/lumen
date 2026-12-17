//! Collect literal CommonJS edges without evaluating any application module.
//! Keep the normal cache and wrapper calling convention, including cycles.
use super::{describe_error, esm::js_string_literal as quote, Engine, Runtime, Value};
use std::collections::HashSet;
use std::path::Path;

impl Runtime {
    pub(super) fn bundle_commonjs(&mut self, key: &str) -> Result<String, String> {
        let global = self.engine.global_this();
        let resolve = self
            .engine
            .ctx()
            .get_member(&global, "__resolveCommonJS")
            .map_err(|_| "missing CommonJS resolver")?;
        let mut queue = vec![key.to_owned()];
        let mut seen = HashSet::from([key.to_owned()]);
        let mut paths = String::new();
        let mut bodies = String::new();
        let mut main = String::new();
        while let Some(path) = queue.pop() {
            let dir = Path::new(&path)
                .parent()
                .and_then(Path::to_str)
                .ok_or("missing parent")?;
            let wrapper = self.commonjs_wrapper(&path)?;
            for spec in Engine::commonjs_requires(&format!("({wrapper})"))
                .map_err(|e| format!("{path}: {e}"))?
            {
                let target = self.engine.call_function(
                    &resolve,
                    Value::Undefined,
                    &[
                        Value::from_string(spec.clone()),
                        Value::from_string(dir.to_owned()),
                    ],
                );
                // A conditional or optional require may only resolve at runtime.
                let Ok(Value::Str(target)) = target else {
                    continue;
                };
                let target = target.to_string();
                if target.starts_with("node:") || target.ends_with(".node") {
                    continue;
                }
                paths.push_str(&format!(
                    "[{},{},{}],",
                    quote(dir),
                    quote(&spec),
                    quote(&target)
                ));
                if seen.insert(target.clone()) {
                    queue.push(target);
                }
            }
            if path == key {
                main = wrapper;
            } else {
                bodies.push_str(&format!("[{},{wrapper}],", quote(&path)));
            }
        }
        Ok(format!(
            "__runMain(process.argv[1],{main},[{paths}],[{bodies}]);"
        ))
    }

    fn commonjs_wrapper(&mut self, key: &str) -> Result<String, String> {
        let mut source = std::fs::read_to_string(key).map_err(|e| format!("{key}: {e}"))?;
        if key.ends_with(".json") {
            source = format!("module.exports = JSON.parse({});", quote(&source));
        } else if key.ends_with(".ts") || key.ends_with(".cts") {
            let global = self.engine.global_this();
            let strip = self
                .engine
                .ctx()
                .get_member(&global, "__lumenStripTypeScriptTypes")
                .map_err(|_| "TypeScript support unavailable")?;
            let stripped = self
                .engine
                .call_function(&strip, Value::Undefined, &[Value::from_string(source)])
                .map_err(|e| describe_error(self.engine.ctx(), &e))?;
            let Value::Str(text) = stripped else {
                return Err("TypeScript transform failed".into());
            };
            source = text.to_string();
        }
        if source.starts_with("#!") {
            source = source
                .split_once('\n')
                .map_or("", |(_, rest)| rest)
                .to_owned();
        }
        Ok(format!(
            "function(exports, require, module, __filename, __dirname) {{\n{source}\n}}"
        ))
    }
}
