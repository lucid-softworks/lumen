//! Additional npm edges. Keep declarations separate from resolved links so
//! edits can preserve peers and optional dependencies in the original format.
use super::{dependencies, document::Value, version, Dependencies, Result};
use std::collections::BTreeSet;

#[derive(Clone, Default, PartialEq)]
pub(super) struct Extras {
    pub optional: Dependencies,
    pub peers: Dependencies,
    pub optional_peers: BTreeSet<String>,
}

impl Extras {
    pub fn read(record: &Value) -> Result<Self> {
        let mut extra = Self {
            optional: dependencies(record, "optionalDependencies")?,
            peers: dependencies(record, "peerDependencies")?,
            ..Self::default()
        };
        for (name, meta) in record.section("peerDependenciesMeta")? {
            if matches!(&meta["optional"], Value::Literal(s) if s=="true") {
                extra.optional_peers.insert(name.clone());
            }
        }
        if let Value::Array(names) = &record["optionalPeers"] {
            for name in names {
                extra.optional_peers.insert(name.text()?.to_owned());
            }
        }
        Ok(extra)
    }

    pub fn write(&self, record: &mut Value, bun: bool) -> Result<()> {
        for (key, map) in [
            ("optionalDependencies", &self.optional),
            ("peerDependencies", &self.peers),
        ] {
            if !map.is_empty() {
                record.set(key, Value::strings(map))?;
            }
        }
        if !self.optional_peers.is_empty() {
            if bun {
                record.set(
                    "optionalPeers",
                    Value::Array(self.optional_peers.iter().map(Value::string).collect()),
                )?;
            } else {
                let mut meta = Value::object();
                for name in &self.optional_peers {
                    let mut flag = Value::object();
                    flag.set("optional", Value::Literal("true".into()))?;
                    meta.set(name, flag)?;
                }
                record.set("peerDependenciesMeta", meta)?;
            }
        }
        Ok(())
    }
}

pub(super) fn optional_peer(record: &Value, name: &str) -> bool {
    matches!(&record["peerDependenciesMeta"][name]["optional"],Value::Literal(s) if s=="true")
        || matches!(&record["optionalPeers"],Value::Array(names) if names.iter().any(|n|n.text().ok()==Some(name)))
}

pub(super) fn compatible(pin: &str, range: &str) -> bool {
    version::highest(std::iter::once(pin), range).is_ok()
}

fn allows(value: &Value, target: &str) -> bool {
    let mut positive = false;
    let mut matched = false;
    let entries = match value {
        Value::Array(items) => items.as_slice(),
        Value::String(_) => std::slice::from_ref(value),
        _ => return true,
    };
    for entry in entries {
        let Ok(s) = entry.text() else { return false };
        if let Some(excluded) = s.strip_prefix('!') {
            if excluded == target {
                return false;
            }
        } else {
            positive = true;
            matched |= s == target || s == "any";
        }
    }
    !positive || matched
}

pub(super) fn supported(record: &Value) -> bool {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    };
    let cpu = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "x86" => "ia32",
        "aarch64" => "arm64",
        other => other,
    };
    allows(&record["os"], os) && allows(&record["cpu"], cpu)
}

impl super::Graph {
    // A failed package may also be required by another parent. Propagate
    // failure through required edges first, then drop unreachable subtrees.
    pub fn prune_optional(
        &mut self,
        errors: std::collections::BTreeMap<String, Box<dyn std::error::Error + Send + Sync>>,
    ) -> Result<()> {
        use super::registry::id;
        let mut failed: BTreeSet<_> = errors.keys().cloned().collect();
        loop {
            let before = failed.len();
            for (parent, pkg) in &self.packages {
                if pkg.deps.iter().any(|(name, pin)| {
                    !pkg.extras.optional.contains_key(name) && failed.contains(&id(name, pin))
                }) {
                    failed.insert(parent.clone());
                }
            }
            if before == failed.len() {
                break;
            }
        }
        if self
            .pins
            .iter()
            .any(|(name, pin)| !self.roots[2].contains_key(name) && failed.contains(&id(name, pin)))
        {
            return Err(errors.into_values().next().unwrap());
        }
        self.pins
            .retain(|name, pin| !failed.contains(&id(name, pin)));
        let mut pending: Vec<_> = self.pins.iter().map(|(n, p)| id(n, p)).collect();
        let mut keep = BTreeSet::new();
        while let Some(key) = pending.pop() {
            if !keep.insert(key.clone()) {
                continue;
            }
            let pkg = self.packages.get_mut(&key).ok_or("missing dependency")?;
            pkg.deps.retain(|n, p| !failed.contains(&id(n, p)));
            pending.extend(pkg.deps.iter().map(|(n, p)| id(n, p)));
        }
        self.packages.retain(|id, _| keep.contains(id));
        Ok(())
    }
}
