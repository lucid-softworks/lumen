//! Resolve JSONC configs in inheritance order, then group files by applicable overrides.
//! CLI rule levels are always applied last. A group shares one plugin realm.
use super::{paths, severity, Options, Result, Rule, RULES};
use crate::pm::document::{parse, Format, Value};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

pub(super) struct Override {
    path: PathBuf,
    files: Vec<String>,
    exclude: Vec<String>,
    item: Value,
}
fn strings(config: &Value, key: &str) -> Result<Vec<String>> {
    match config.get(key) {
        None => Ok(vec![]),
        Some(Value::Array(items)) => items
            .iter()
            .map(|v| {
                v.text()
                    .map(str::to_owned)
                    .map_err(|_| format!("{key} must contain strings"))
            })
            .collect(),
        _ => Err(format!("{key} must be an array")),
    }
}

pub(super) fn groups(
    files: Vec<PathBuf>,
    layers: &[Override],
    base: &Options,
    rules: &[(String, u8)],
) -> Result<Vec<(Options, Vec<PathBuf>)>> {
    let mut groups = BTreeMap::<Vec<usize>, Vec<PathBuf>>::new();
    if layers.is_empty() {
        groups.insert(Vec::new(), files);
    } else {
        let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
        for path in files {
            let rel = path
                .strip_prefix(&cwd)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            let mut keys = vec![];
            for (i, layer) in layers.iter().enumerate() {
                let matches = |p: &String| paths::matches(p.trim_start_matches("./"), &rel);
                if layer.files.iter().any(matches) && !layer.exclude.iter().any(matches) {
                    keys.push(i)
                }
            }
            groups.entry(keys).or_default().push(path);
        }
    }
    groups
        .into_iter()
        .map(|(keys, files)| {
            let mut opt = base.clone();
            for index in keys {
                let layer = &layers[index];
                opt.apply(&layer.path, &layer.item)?;
            }
            opt.cli(rules)?;
            Ok((opt, files))
        })
        .collect()
}
impl Options {
    fn set(&mut self, key: &str, v: u8) -> Result<()> {
        let key = key.trim().trim_matches(['"', '\'']);
        match key {
            "all" | "*" => self.levels.fill(Some(v)),
            _ if key.ends_with("/*") => {
                let mut found = false;
                for (id, name, ..) in RULES {
                    if name.starts_with(&key[..key.len() - 1]) {
                        self.levels[*id as usize] = Some(v);
                        found = true
                    }
                }
                if !found {
                    return Err(format!("unknown plugin '{key}'"));
                }
            }
            _ => {
                let r = Rule::parse(key).ok_or_else(|| format!("unsupported rule '{key}'"))?;
                self.levels[r as usize] = Some(v);
            }
        }
        Ok(())
    }
    pub(super) fn configure(
        &mut self,
        path: &Path,
        layers: &mut Vec<Override>,
        stack: &mut Vec<PathBuf>,
    ) -> Result<()> {
        let path = path
            .canonicalize()
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if stack.contains(&path) || stack.len() >= 64 {
            return Err(format!(
                "cyclic or too deeply nested config: {}",
                path.display()
            ));
        }
        stack.push(path.clone());
        let src = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let config = parse(&src, Format::Bun).map_err(|e| format!("{}: {e}", path.display()))?;
        config.entries().map_err(|e| e.to_string())?;
        for base in strings(&config, "extends")? {
            self.configure(&path.with_file_name(base), layers, stack)?;
        }
        self.apply(&path, &config)?;
        self.ignore.extend(strings(&config, "ignorePatterns")?);
        if let Some(overrides) = config.get("overrides") {
            let Value::Array(list) = overrides else {
                return Err("overrides must be an array".into());
            };
            for item in list {
                let files = strings(item, "files")?;
                if files.is_empty() {
                    return Err("overrides require files".into());
                }
                let exclude = strings(item, "excludeFiles")?;
                layers.push(Override {
                    path: path.clone(),
                    files,
                    exclude,
                    item: item.clone(),
                });
            }
        }
        stack.pop();
        Ok(())
    }
    fn apply(&mut self, path: &Path, config: &Value) -> Result<()> {
        self.plugin.load(path, config)?;
        let names = strings(config, "plugins")?;
        if config.get("plugins").is_some() {
            for (id, name, _, _) in RULES {
                if let Some((plugin, _)) = name.split_once('/') {
                    if !names.iter().any(|n| n == plugin) {
                        self.levels[*id as usize] = Some(0)
                    }
                }
            }
        }
        if let Some(categories) = config.get("categories") {
            for (category, level) in categories.entries().map_err(|e| e.to_string())? {
                let value = match level {
                    Value::String(s) | Value::Literal(s) => severity(s)?,
                    _ => return Err(format!("invalid severity for {category}")),
                };
                match category.as_str() {
                    "correctness" => {
                        for (id, _, default, _) in RULES {
                            if *default != 0 {
                                self.levels[*id as usize] = Some(value)
                            }
                        }
                    }
                    "all" => self.levels.fill(Some(value)),
                    _ => return Err(format!("unsupported rule category {category}")),
                }
            }
        }
        for (key, v) in config.section("rules").map_err(|e| e.to_string())? {
            let (level, args) = match v {
                Value::Array(values) => {
                    (values.first().ok_or("missing rule severity")?, &values[1..])
                }
                other => (other, &[][..]),
            };
            let v = match level {
                Value::String(s) | Value::Literal(s) => severity(s)?,
                _ => return Err(format!("invalid severity for {key}")),
            };
            if Rule::parse(key).is_none() && key.contains('/') && !self.plugin.modules.is_empty() {
                self.plugin.rule(key, v, args);
                continue;
            }
            if !args.is_empty() {
                return Err(format!("unsupported options for {key}"));
            }
            self.set(key, v)?;
        }
        Ok(())
    }
    pub(super) fn cli(&mut self, rules: &[(String, u8)]) -> Result<()> {
        for (name, v) in rules {
            if !self.plugin.set_level(name, *v) || name == "all" || name == "*" {
                self.set(name, *v)?
            }
        }
        Ok(())
    }
}
