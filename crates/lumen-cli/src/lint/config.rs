//! Resolve JSONC configs in inheritance order, then group files by applicable overrides.
//! CLI rule levels are always applied last. A group shares one plugin realm.
use super::{paths, severity, Options, Result, Rule, RULES};
use crate::pm::document::{parse, Format, Value};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Default)]
pub(super) struct Native {
    pub console_allow: Vec<String>,
    pub unused: UnusedOptions,
    pub globals: std::collections::BTreeMap<String, bool>,
    pub env: std::collections::BTreeMap<String, bool>,
    pub typeof_undef: bool,
    pub smart_eq: bool,
    pub max_params: Option<usize>,
    pub inner_bool: bool,
    pub null_eq: String,
    pub ignore_export: bool,
    pub ignore_import: bool,
    pub ignore_destructuring: bool,
}
#[derive(Clone, Default)]
pub(super) struct UnusedOptions {
    pub vars: Option<String>,
    pub params: Option<String>,
    pub caught: Option<String>,
    pub local: bool,
    pub args: String,
    pub skip_catch: bool,
}
impl UnusedOptions {
    fn parse(value: &Value) -> Result<Self> {
        let mut opt = Self::default();
        if let Value::String(mode) = value {
            opt.local = match mode.as_str() {
                "local" => true,
                "all" => false,
                _ => return Err("invalid no-unused-vars mode".into()),
            };
            return Ok(opt);
        }
        for (k, v) in value.entries().map_err(|e| e.to_string())? {
            let s = v
                .text()
                .map_err(|_| format!("expected string option {k}"))?;
            match k.as_str() {
                "vars" if matches!(s, "all" | "local") => opt.local = s == "local",
                "args" if matches!(s, "none" | "after-used" | "all") => opt.args = s.to_string(),
                "caughtErrors" if matches!(s, "none" | "all") => opt.skip_catch = s == "none",
                "varsIgnorePattern" | "argsIgnorePattern" | "caughtErrorsIgnorePattern" => {
                    lumen_host::TextPattern::new(s).map_err(|e| format!("{k}: {e}"))?;
                    let target = match k.as_str() {
                        "varsIgnorePattern" => &mut opt.vars,
                        "argsIgnorePattern" => &mut opt.params,
                        _ => &mut opt.caught,
                    };
                    *target = Some(s.to_string())
                }
                _ => return Err(format!("invalid or unsupported no-unused-vars option {k}")),
            }
        }
        Ok(opt)
    }
}
impl Native {
    fn options(&mut self, rule: Rule, args: &[Value]) -> Result<()> {
        let invalid = || format!("invalid or unsupported options for {}", rule.name());
        let keys = |obj: &Value, known: &[&str]| -> Result<()> {
            if obj
                .entries()
                .map_err(|_| invalid())?
                .iter()
                .all(|(k, _)| known.contains(&k.as_str()))
            {
                Ok(())
            } else {
                Err(invalid())
            }
        };
        match (rule, args) {
            (Rule::MaxParams, [value]) => {
                let v = if let Value::Object(_) = value {
                    keys(value, &["max", "maximum"])?;
                    value
                        .get("max")
                        .or_else(|| value.get("maximum"))
                        .ok_or_else(invalid)?
                } else {
                    value
                };
                if let Value::Literal(n) = v {
                    self.max_params = Some(n.parse().map_err(|_| invalid())?)
                } else {
                    return Err(invalid());
                }
            }
            (Rule::Unused, [value]) => self.unused = UnusedOptions::parse(value)?,
            (Rule::Undef, [value]) => {
                keys(value, &["typeof"])?;
                self.typeof_undef = value["typeof"] == Value::Literal("true".into())
            }
            (Rule::ExtraBool, [options]) => {
                keys(options, &["enforceForInnerExpressions"])?;
                self.inner_bool = match options.get("enforceForInnerExpressions") {
                    None => false,
                    Some(Value::Literal(v)) if v == "true" || v == "false" => v == "true",
                    _ => return Err(invalid()),
                };
            }
            (Rule::Console, [options]) => {
                keys(options, &["allow"])?;
                self.console_allow = strings(options, "allow")?;
            }
            (Rule::Eq, [Value::String(mode), rest @ ..])
                if matches!(mode.as_str(), "always" | "smart") && rest.len() <= 1 =>
            {
                self.smart_eq = mode == "smart";
                self.null_eq = if let Some(obj) = rest.first() {
                    keys(obj, &["null"])?;
                    match obj["null"].text().map_err(|_| invalid())? {
                        v @ ("always" | "never" | "ignore") => v.to_owned(),
                        _ => return Err(invalid()),
                    }
                } else {
                    String::new()
                };
            }
            (Rule::RedundantRename, [options]) => {
                keys(
                    options,
                    &["ignoreDestructuring", "ignoreImport", "ignoreExport"],
                )?;
                let flag = |name: &str| match options.get(name) {
                    None => Ok(false),
                    Some(Value::Literal(v)) if v == "true" || v == "false" => Ok(v == "true"),
                    _ => Err(invalid()),
                };
                self.ignore_destructuring = flag("ignoreDestructuring")?;
                self.ignore_import = flag("ignoreImport")?;
                self.ignore_export = flag("ignoreExport")?;
            }
            _ => return Err(invalid()),
        }
        Ok(())
    }
}

pub(super) struct Override {
    root: PathBuf,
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
                let file = if layer.root.as_os_str().is_empty() {
                    rel.as_str()
                } else {
                    rel.strip_prefix(&layer.root.to_string_lossy().replace('\\', "/"))
                        .unwrap_or(&rel)
                        .trim_start_matches('/')
                };
                let matches = |p: &String| paths::matches(p.trim_start_matches("./"), file);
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
            "all" | "*" | "correctness" | "style" | "perf" | "suspicious" | "restriction"
            | "nursery" | "pedantic" => {
                for (id, name, ..) in RULES {
                    let category = id.category();
                    let selected =
                        key == "*" || key == "all" && category != "nursery" || category == key;
                    let enabled = name.split_once('/').is_none_or(|(p, _)| {
                        matches!(p, "unicorn" | "typescript" | "oxc")
                            || self.extra_plugins.iter().any(|k| k == p)
                    });
                    if selected && (v == 0 || enabled) {
                        self.levels[*id as usize] = Some(v)
                    }
                }
            }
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
                    root: PathBuf::new(),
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
        for (k, v) in config.section("globals").map_err(|e| e.to_string())? {
            match v {
                Value::String(s)
                    if matches!(
                        s.as_str(),
                        "off" | "readonly" | "readable" | "writable" | "writeable"
                    ) =>
                {
                    self.native.globals.insert(k.clone(), s != "off");
                }
                Value::Literal(s) if s == "true" || s == "false" => {
                    self.native.globals.insert(k.clone(), true);
                }
                _ => return Err(format!("invalid global setting for {k}")),
            }
        }
        for (k, v) in config.section("env").map_err(|e| e.to_string())? {
            match v {
                Value::Literal(s) if s == "true" || s == "false" => {
                    self.native.env.insert(k.clone(), s == "true");
                }
                _ => return Err(format!("invalid environment setting for {k}")),
            }
        }
        let names = strings(config, "plugins")?;
        if config.get("plugins").is_some() {
            self.extra_plugins.extend(names.iter().cloned());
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
                if !matches!(
                    category.as_str(),
                    "all"
                        | "correctness"
                        | "style"
                        | "suspicious"
                        | "restriction"
                        | "nursery"
                        | "pedantic"
                        | "perf"
                ) {
                    return Err(format!("unsupported rule category {category}"));
                }
                self.set(category, value)?;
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
                self.native.options(
                    Rule::parse(key).ok_or_else(|| format!("unsupported rule {key}"))?,
                    args,
                )?;
            }
            self.set(key, v)?;
        }
        Ok(())
    }
    pub(super) fn cli(&mut self, rules: &[(String, u8)]) -> Result<()> {
        for (rule, key, _, _) in RULES {
            if rule.category() == "correctness"
                && key
                    .split_once('/')
                    .is_some_and(|(p, _)| self.extra_plugins.iter().any(|name| name == p))
            {
                self.levels[*rule as usize].get_or_insert(1);
            }
        }
        for (name, v) in rules {
            if !self.plugin.set_level(name, *v) || name == "all" || name == "*" {
                self.set(name, *v)?
            }
        }
        Ok(())
    }
}

/// A nested project starts with CLI defaults and reads its nearest config.
/// Only an explicit extends entry imports levels from the parent project.
pub(super) fn projects(
    files: Vec<PathBuf>,
    base: &Options,
    layers: &[Override],
    nested: Option<&Options>,
    rules: &[(String, u8)],
) -> Result<Vec<(Options, Vec<PathBuf>)>> {
    let Some(initial) = nested else {
        return groups(files, layers, base, rules);
    };
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let mut roots = BTreeMap::<Option<PathBuf>, Vec<PathBuf>>::new();
    let mut seen = BTreeMap::<PathBuf, Option<PathBuf>>::new();
    for file in files {
        let absolute = cwd.join(&file);
        let mut found = None;
        let mut pending = Vec::new();
        if let Ok(rel) = absolute.strip_prefix(&cwd) {
            if !rel
                .components()
                .any(|c| c == std::path::Component::ParentDir)
            {
                for dir in rel
                    .ancestors()
                    .skip(1)
                    .take_while(|d| !d.as_os_str().is_empty())
                {
                    if let Some(cached) = seen.get(dir) {
                        found = cached.clone();
                        break;
                    }
                    pending.push(dir);
                    if dir.join(".oxlintrc.json").is_file() {
                        found = Some(dir.to_owned());
                        break;
                    }
                }
            }
        }
        for dir in pending {
            seen.insert(dir.to_owned(), found.clone());
        }
        roots.entry(found).or_default().push(file)
    }
    let mut result = Vec::new();
    for (root, mut batch) in roots {
        if let Some(dir) = root {
            let mut opts = initial.clone();
            opts.ignore.clear();
            let mut local = Vec::new();
            opts.configure(&dir.join(".oxlintrc.json"), &mut local, &mut Vec::new())?;
            let relative = |path: &Path| {
                let p = path.strip_prefix(&cwd).unwrap_or(path);
                p.strip_prefix(&dir)
                    .unwrap_or(p)
                    .to_string_lossy()
                    .replace('\\', "/")
            };
            if !opts.no_ignore && !opts.ignore.is_empty() {
                batch.retain(|file| {
                    let rel = relative(file);
                    !opts.ignore.iter().fold(false, |ignored, pattern| {
                        let negative = pattern.starts_with('!');
                        let pat = pattern.trim_start_matches('!').trim_matches('/');
                        if paths::matches(pat, &rel)
                            || rel
                                .match_indices('/')
                                .any(|(i, _)| paths::matches(pat, &rel[..i]))
                        {
                            !negative
                        } else {
                            ignored
                        }
                    })
                });
            }
            for layer in &mut local {
                layer.root = dir.clone();
            }
            if !batch.is_empty() {
                result.extend(groups(batch, &local, &opts, rules)?)
            }
        } else {
            result.extend(groups(batch, layers, base, rules)?)
        }
    }
    Ok(result)
}
