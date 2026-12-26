//! Execute configured rule modules inside Lumen. Source being checked is only
//! passed as data. Plugins themselves are trusted project code.
use super::{rules::Checks, scan::Kind, Finding, Result};
use crate::pm::document::{parse, quote, Format, Value};
use lumen_runtime::{Runtime, Value as Js};
use std::{
    fmt::Write,
    path::{Path, PathBuf},
};

#[derive(Clone, Default)]
pub(super) struct Config {
    pub modules: Vec<(String, Option<String>)>,
    root: PathBuf,
    rules: Vec<(String, u8, Value)>,
    settings: String,
}
impl Config {
    pub fn enabled(&self) -> usize {
        self.rules.iter().filter(|r| r.1 != 0).count()
    }
    pub fn load(&mut self, path: &Path, config: &Value) -> Result<()> {
        if let Some(settings) = config.get("settings") {
            self.settings = settings.json()
        } else if self.settings.is_empty() {
            self.settings = "{}".into()
        }
        let Some(plugins) = config.get("jsPlugins") else {
            return Ok(());
        };
        let Value::Array(items) = plugins else {
            return Err("jsPlugins must be an array".into());
        };
        let root = std::path::absolute(path)
            .map_err(|e| e.to_string())?
            .with_file_name("__lumen_lint__.mjs");
        if !self.modules.is_empty() && self.root != root {
            return Err("multiple jsPlugins directories in the same config are unsupported".into());
        }
        self.root = root;
        for item in items {
            let text = |v: &Value| {
                v.text()
                    .map(String::from)
                    .map_err(|e| format!("invalid jsPlugins entry: {e}"))
            };
            let (spec, name) = match item {
                Value::String(s) => (s.clone(), None),
                _ => (text(&item["specifier"])?, Some(text(&item["name"])?)),
            };
            let entry = (spec, name);
            if !self.modules.contains(&entry) {
                self.modules.push(entry)
            }
        }
        Ok(())
    }
    pub fn rule(&mut self, key: &str, v: u8, args: &[Value]) {
        if let Some(item) = self.rules.iter_mut().find(|r| r.0 == key) {
            item.1 = v;
            if !args.is_empty() {
                item.2 = Value::Array(args.to_vec())
            }
        } else {
            self.rules
                .push((key.into(), v, Value::Array(args.to_vec())))
        }
    }
    pub fn set_level(&mut self, key: &str, level: u8) -> bool {
        let mut found = false;
        for (name, v, _) in &mut self.rules {
            if matches!(key, "*" | "all")
                || name == key
                || key
                    .strip_suffix("/*")
                    .is_some_and(|p| name.rsplit_once('/').is_some_and(|(k, _)| p == k))
            {
                found = true;
                *v = level;
            }
        }
        found
    }
}
pub(super) struct Host {
    runtime: Runtime,
    call: Js,
}
impl Host {
    pub fn start(config: &Config) -> Result<Option<Self>> {
        if config.enabled() == 0 {
            return Ok(None);
        }
        let mut code = String::new();
        for (i, (spec, _)) in config.modules.iter().enumerate() {
            write!(code, "import * as p{i} from ").unwrap();
            quote(&mut code, spec);
            code.push_str(";\n");
        }
        code.push_str(include_str!("plugin.js"));
        for (i, (spec, name)) in config.modules.iter().enumerate() {
            write!(code, "\nregister(p{i},").unwrap();
            quote(&mut code, spec);
            code.push(',');
            quote(&mut code, name.as_deref().unwrap_or(""));
            code.push_str(");\n")
        }
        // Settings and rule options are JSON data, never module source.
        let mut opts = Vec::new();
        for (key, level, args) in &config.rules {
            if *level > 0 {
                opts.push(Value::Array(vec![
                    Value::string(key),
                    Value::Literal(level.to_string()),
                    args.clone(),
                ]))
            }
        }
        code.push_str("configure(JSON.parse(");
        quote(&mut code, &Value::Array(opts).json());
        code.push_str("),JSON.parse(");
        quote(&mut code, &config.settings);
        code.push_str("));\n");
        let mut runtime =
            Runtime::try_with_tier(Some(lumen_host::Tier::Interp)).map_err(|e| e.to_string())?;
        let call = runtime
            .eval_module(&code, config.root.to_str().ok_or("non-UTF8 config path")?)
            .map_err(|e| format!("loading lint plugins: {e}"))?
            .get("lintFile")?;
        Ok(Some(Self { runtime, call }))
    }
    pub fn run(&mut self, checks: &mut Checks<'_, '_>, path: &Path) -> Result<()> {
        let file = checks.f;
        let src = file.src;
        let mut ranges = String::from("[");
        let mut offsets = Vec::new();
        // ESTree ranges count UTF-16 units. Diagnostics returned to the CLI
        // use byte offsets. Never accept an offset inside a surrogate pair.
        if !src.is_ascii() {
            for (i, c) in src.char_indices() {
                offsets.push(i);
                if c.len_utf16() == 2 {
                    offsets.push(usize::MAX)
                }
            }
            offsets.push(src.len());
        }
        // Tokens and comments are each ordered, so conversion is linear.
        let convert = || {
            let mut cursor = 0;
            let offsets = &offsets;
            move |n: usize| -> Result<usize> {
                if offsets.is_empty() {
                    return Ok(n);
                }
                while let Some(&v) = offsets.get(cursor) {
                    if v == n {
                        return Ok(cursor);
                    }
                    cursor += 1;
                }
                Err("invalid lint token boundary".into())
            }
        };
        let mut offset = convert();
        for (i, t) in file.t.iter().enumerate() {
            if i > 0 {
                ranges.push(',')
            }
            let kind = match t.kind {
                Kind::Name => 0,
                Kind::Number => 1,
                Kind::String => 2,
                Kind::Regex => 3,
                Kind::Op => 4,
                Kind::Tag => 5,
                Kind::Text => 6,
            };
            write!(
                ranges,
                "[{},{},{},{}]",
                offset(t.start)?,
                offset(t.end)?,
                t.pair,
                kind
            )
            .unwrap()
        }
        ranges.push(']');
        let mut comments = String::from("[");
        let mut offset = convert();
        for (i, r) in file.comments.iter().enumerate() {
            if i > 0 {
                comments.push(',')
            }
            write!(comments, "[{},{}]", offset(r.start)?, offset(r.end)?).unwrap();
        }
        comments.push(']');
        let filename = std::path::absolute(path).map_err(|e| e.to_string())?;
        let args = [
            Js::str(src),
            Js::from_string(filename.to_string_lossy().into_owned()),
            Js::from_string(ranges),
            Js::from_string(comments),
        ];
        let engine = self.runtime.engine();
        let reply = engine
            .call_function(&self.call, Js::Undefined, &args)
            .map_err(|e| {
                let text = engine
                    .ctx()
                    .coerce_string(&e)
                    .map(|s| s.to_string())
                    .unwrap_or_default();
                format!("{}: lint plugin failed: {text}", path.display())
            })?;
        let Js::Str(json) = reply else {
            return Err("invalid lint plugin response".into());
        };
        let Value::Array(list) = parse(&json, Format::Json).map_err(|e| e.to_string())? else {
            return Err("invalid plugin diagnostics".into());
        };
        let span = |v: &Value| {
            let Value::Array(pair) = v else {
                return Err("expected plugin source range".to_string());
            };
            let index = |v: &Value| -> Result<usize> {
                let Value::Literal(s) = v else {
                    return Err("invalid plugin offset".into());
                };
                let n = s.parse::<usize>().map_err(|_| "invalid plugin offset")?;
                let byte = if offsets.is_empty() {
                    n
                } else {
                    offsets.get(n).copied().unwrap_or(usize::MAX)
                };
                if !src.is_char_boundary(byte) {
                    return Err("plugin offset outside source or inside surrogate pair".into());
                }
                Ok(byte)
            };
            let [a, b] = pair.as_slice() else {
                return Err("invalid plugin range".into());
            };
            let range = index(a)?..index(b)?;
            if range.start > range.end {
                return Err("reversed plugin range".into());
            }
            Ok(range)
        };
        for row in list {
            let key = row["rule"].text().map_err(|e| e.to_string())?;
            let range = span(&row["range"])?;
            if checks.disabled.iter().any(|(s, r)| {
                s.contains(&range.start) && r.as_deref().is_none_or(|name| name == key)
            }) {
                continue;
            }
            let fix = match row.get("fix") {
                Some(v @ Value::Object(_)) => Some((
                    span(&v["range"])?,
                    v["text"].text().map_err(|e| e.to_string())?.to_owned(),
                )),
                _ => None,
            };
            checks.out.push(Finding {
                secondary: Vec::new(),
                rule: Some(key.to_owned().into()),
                range,
                level: if row["level"] == Value::Literal("2".into()) {
                    2
                } else {
                    1
                },
                message: row["message"]
                    .text()
                    .map_err(|e| e.to_string())?
                    .to_owned()
                    .into(),
                fix,
            })
        }
        Ok(())
    }
}
