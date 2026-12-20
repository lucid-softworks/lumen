//! npm registry resolution and project manifest commands.
mod store;

use anyhow::{bail, ensure, Context, Result};
use node_semver::{Range, Version};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::BTreeMap, fs, path::Path, time::Duration};

pub const USAGE: &str = "lumen-cli install [--frozen-lockfile] [--offline]
       lumen-cli add [-D|--save-dev] <name>[@version] ...
       lumen-cli remove <name> ...";

type Dependencies = BTreeMap<String, String>;

#[derive(Default, Serialize, Deserialize, PartialEq)]
struct Lock {
    roots: Dependencies,
    resolutions: Dependencies,
    packages: BTreeMap<String, Package>,
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
struct Package {
    #[serde(default)]
    dependencies: Dependencies,
    dist: Dist,
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
struct Dist {
    integrity: String,
    tarball: String,
}

#[derive(Deserialize)]
struct Metadata {
    #[serde(rename = "dist-tags")]
    tags: Dependencies,
    versions: BTreeMap<String, Value>,
}

fn validate_name(name: &str) -> Result<()> {
    let valid = |s: &str| {
        !s.is_empty()
            && !s.starts_with('.')
            && !s.eq_ignore_ascii_case("node_modules")
            && s.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
    };
    let ok = match name.strip_prefix('@') {
        Some(scoped) => scoped
            .split_once('/')
            .is_some_and(|(scope, pkg)| valid(scope) && valid(pkg)),
        None => valid(name),
    };
    ensure!(ok, "invalid package name {name:?}");
    Ok(())
}

struct Registry {
    agent: ureq::Agent,
    base: String,
    offline: bool,
    metadata: BTreeMap<String, Metadata>,
}

impl Registry {
    fn get(&self, url: &str) -> Result<Vec<u8>> {
        ensure!(!self.offline, "offline cache miss for {url}");
        ensure!(
            url.starts_with(&self.base),
            "tarball outside configured registry: {url}"
        );
        Ok(self
            .agent
            .get(url)
            .header(
                "Accept",
                "application/vnd.npm.install-v1+json, application/json, */*",
            )
            .call()?
            .body_mut()
            .with_config()
            .limit(128 << 20)
            .read_to_vec()?)
    }

    fn select(&mut self, name: &str, spec: &str) -> Result<(String, Package)> {
        if !self.metadata.contains_key(name) {
            let url = format!("{}{}", self.base, name.replace('/', "%2f"));
            self.metadata
                .insert(name.into(), serde_json::from_slice(&self.get(&url)?)?);
        }
        let metadata = &self.metadata[name];
        let version = if let Some(tag) = metadata.tags.get(spec) {
            tag.clone()
        } else {
            let range = Range::parse(spec).context("expected an npm version range or tag")?;
            metadata
                .versions
                .keys()
                .filter_map(|v| Some((Version::parse(v).ok()?, v)))
                .filter(|(v, _)| range.satisfies(v))
                .max_by(|a, b| a.0.cmp(&b.0))
                .context("no matching version")?
                .1
                .clone()
        };
        let package = metadata
            .versions
            .get(&version)
            .context("missing tagged version")?;
        Ok((
            version,
            serde_json::from_value(package.clone())
                .context("expected npm metadata with dist.integrity")?,
        ))
    }
}

impl Lock {
    fn resolve(
        roots: Dependencies,
        old: &Lock,
        registry: &mut Registry,
        frozen: bool,
    ) -> Result<Self> {
        ensure!(
            !frozen || roots == old.roots,
            "package.json differs from lumen.lock"
        );
        let mut pending: Vec<_> = roots.clone().into_iter().collect();
        let mut lock = Self {
            roots,
            ..Default::default()
        };
        while let Some((name, spec)) = pending.pop() {
            validate_name(&name)?;
            let request = format!("{name}@{spec}");
            if lock.resolutions.contains_key(&request) {
                continue;
            }
            let (version, package) = if let Some(v) = old.resolutions.get(&request) {
                (
                    v.clone(),
                    old.packages
                        .get(&format!("{name}@{v}"))
                        .context("incomplete lumen.lock")?
                        .clone(),
                )
            } else {
                ensure!(!frozen, "missing resolution for {request} in lumen.lock");
                registry
                    .select(&name, &spec)
                    .with_context(|| format!("resolving {request}"))?
            };
            ensure!(
                Version::parse(&version).is_ok()
                    && version
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b".-+".contains(&c)),
                "invalid version {version}"
            );
            let id = format!("{name}@{version}");
            lock.resolutions.insert(request, version);
            if let std::collections::btree_map::Entry::Vacant(entry) = lock.packages.entry(id) {
                pending.extend(package.dependencies.clone());
                entry.insert(package);
            }
        }
        ensure!(!frozen || lock == *old, "outdated lumen.lock");
        Ok(lock)
    }

    fn directory(&self, name: &str, spec: &str) -> String {
        format!(
            "{}@{}",
            name.replace('/', "+"),
            self.resolutions[&format!("{name}@{spec}")]
        )
    }
}

fn read_json(path: &str) -> Result<Value> {
    serde_json::from_slice(&fs::read(path)?).with_context(|| format!("invalid {path}"))
}

pub fn run(command: &str, args: impl Iterator<Item = String>) -> Result<()> {
    let install = matches!(command, "install" | "i");
    let add = command == "add";
    let mut dev = false;
    let mut frozen = false;
    let mut offline = false;
    let mut names = Vec::new();
    for arg in args {
        match arg.as_str() {
            "--help" | "-h" => {
                println!("{USAGE}");
                return Ok(());
            }
            "--frozen-lockfile" if install => frozen = true,
            "--offline" => offline = true,
            "-D" | "--save-dev" if add => dev = true,
            _ if arg.starts_with('-') || install => bail!("unexpected argument {arg}\n{USAGE}"),
            _ => names.push(arg),
        }
    }
    ensure!(install || !names.is_empty(), "{USAGE}");
    let mut manifest = if add && !Path::new("package.json").try_exists()? {
        json!({})
    } else {
        read_json("package.json").context("reading package.json")?
    };
    ensure!(manifest.is_object(), "expected a package.json object");
    let mut sections = [Dependencies::new(), Dependencies::new()];
    let keys = ["dependencies", "devDependencies"];
    for (section, key) in sections.iter_mut().zip(keys) {
        if let Some(value) = manifest.get(key) {
            *section =
                serde_json::from_value(value.clone()).with_context(|| format!("invalid {key}"))?;
        }
    }
    let mut old = if Path::new("lumen.lock").try_exists()? {
        serde_json::from_value(read_json("lumen.lock")?).context("invalid lumen.lock")?
    } else {
        ensure!(!frozen, "missing lumen.lock");
        Lock::default()
    };
    let base =
        std::env::var("LUMEN_REGISTRY").unwrap_or_else(|_| "https://registry.npmjs.org".into());
    ensure!(
        base.starts_with("https://") || base.starts_with("http://127.0.0.1:"),
        "registry must use HTTPS or loopback"
    );
    let mut registry = Registry {
        agent: ureq::Agent::config_builder()
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(60)))
            .build()
            .into(),
        base: format!("{}/", base.trim_end_matches('/')),
        offline,
        metadata: BTreeMap::new(),
    };
    for arg in names {
        let explicit = arg.rsplit_once('@').filter(|(n, _)| !n.is_empty());
        let (name, spec) = explicit.unwrap_or((&arg, "latest"));
        validate_name(name)?;
        ensure!(
            !spec.is_empty() && (add || arg == name),
            "invalid package argument {arg}"
        );
        let [prod, development] = &mut sections;
        let present = prod.remove(name).or(development.remove(name));
        if add {
            // Save unqualified adds as caret ranges, pinning the actual dist-tag
            // even if a higher matching version exists under a different tag.
            let saved = if explicit.is_none() {
                let (version, package) = registry
                    .select(name, "latest")
                    .with_context(|| format!("resolving {name}@latest"))?;
                let range = format!("^{version}");
                old.packages.insert(format!("{name}@{version}"), package);
                old.resolutions.insert(format!("{name}@{range}"), version);
                range
            } else {
                spec.to_owned()
            };
            sections[usize::from(dev)].insert(name.into(), saved);
        } else {
            ensure!(present.is_some(), "{name} is not a direct dependency");
        }
    }
    let mut roots = sections[0].clone();
    for (name, spec) in &sections[1] {
        ensure!(
            roots.insert(name.clone(), spec.clone()).is_none(),
            "duplicate dependency {name}"
        );
    }
    let lock = Lock::resolve(roots, &old, &mut registry, frozen)?;
    if !install {
        for (section, key) in sections.iter().zip(keys) {
            if !section.is_empty() || manifest.get(key).is_some() {
                manifest[key] = json!(section);
            }
        }
    }
    store::install(&registry, &lock, (!install).then_some(manifest), !frozen)?;
    println!("Installed {} packages", lock.packages.len());
    Ok(())
}
