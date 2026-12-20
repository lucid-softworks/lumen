//! Build links in a sibling directory, then swap the tree and metadata together.
use super::{registry, store, Dependencies, Graph, Result};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

fn links(modules: &Path, deps: &Dependencies, prefix: &str, check: bool) -> Result<()> {
    for (name, version) in deps {
        let dest = modules.join(name);
        let (target_name, version) = registry::parts(name, version);
        let id = format!("{}@{version}", target_name.replace('/', "+"));
        let scope = if name.starts_with('@') { ".." } else { "" };
        let target = Path::new(scope)
            .join(prefix)
            .join(id)
            .join("node_modules")
            .join(target_name);
        if check {
            if fs::read_link(&dest)? != target {
                return Err("changed dependency link".into());
            }
            continue;
        }
        fs::create_dir_all(dest.parent().unwrap())?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, dest)?;
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir(target, dest)?;
    }
    Ok(())
}

struct Stage {
    path: PathBuf,
    moves: Vec<(PathBuf, PathBuf)>,
}

impl Stage {
    fn new() -> Result<Self> {
        for i in 0..100 {
            let path = PathBuf::from(format!(".lumen-{}-{i}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => {
                    return Ok(Self {
                        path,
                        moves: Vec::new(),
                    })
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.into()),
            }
        }
        Err("cannot create staging directory".into())
    }
    fn rename(&mut self, from: PathBuf, to: PathBuf) -> Result<()> {
        fs::rename(&from, &to)?;
        self.moves.push((from, to));
        Ok(())
    }
    fn replace(&mut self, name: &str) -> Result<()> {
        let dest = PathBuf::from(name);
        if dest.try_exists()? {
            self.rename(dest.clone(), self.path.join(format!("old-{name}")))?;
        }
        self.rename(self.path.join(name), dest)
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        for (from, to) in self.moves.drain(..).rev() {
            if let Err(error) = fs::rename(to, from) {
                eprintln!(
                    "rollback failed: {error}. Backups retained in {}",
                    self.path.display()
                );
                return;
            }
        }
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn stamp(tree: &Path, store: &Path, graph: &Graph) -> Result<String> {
    use std::io::Write;
    let mut bytes = Vec::new();
    writeln!(bytes, "v2 {:?} {:?}", store.canonicalize()?, graph.pins)?;
    links(tree, &graph.pins, ".lumen", true)?;
    for (id, pkg) in &graph.packages {
        writeln!(bytes, "{id} {} {:?}", pkg.integrity, pkg.deps)?;
        let local = tree
            .join(".lumen")
            .join(id.replace('/', "+"))
            .join("node_modules");
        links(&local, &pkg.deps, "../..", true)?;
        let (name, _) = id.rsplit_once('@').unwrap();
        store::stamp(store, pkg, &local.join(name), &mut bytes)?;
    }
    Ok(format!("v2 {}\n", lumen_node::sha512_base64(&bytes)))
}

pub(super) fn apply(
    graph: &Graph,
    offline: bool,
    updates: Vec<(&str, String)>,
    client: &lumen_web::RegistryClient,
) -> Result<bool> {
    let modules = Path::new("node_modules");
    if let Ok(meta) = modules.symlink_metadata() {
        if !meta.is_dir()
            || (!modules.join(".lumen/installed").is_file()
                && fs::read_dir(modules)?.next().is_some())
        {
            return Err("unmanaged node_modules. Move it aside before installing".into());
        }
    }
    let store = store::root()?;
    if updates.is_empty() {
        if let Ok(previous) = fs::read_to_string(modules.join(".lumen/installed")) {
            if stamp(modules, &store, graph).is_ok_and(|current| current == previous) {
                return Ok(false);
            }
        }
    }
    let mut stage = Stage::new()?;
    let tree = stage.path.join(modules);
    let virtual_store = tree.join(".lumen");
    fs::create_dir_all(&virtual_store)?;
    registry::parallel(graph.packages.iter().collect(), |(id, pkg)| {
        let (name, _) = id.rsplit_once('@').unwrap();
        let local = virtual_store.join(id.replace('/', "+")).join(modules);
        store::install(&store, client, pkg, &local.join(name), offline)
            .map_err(|e| format!("installing {id}: {e}"))?;
        links(&local, &pkg.deps, "../..", false)
    })?;
    links(&tree, &graph.pins, ".lumen", false)?;
    fs::write(
        virtual_store.join("installed"),
        stamp(&tree, &store, graph)?,
    )?;
    for (name, contents) in &updates {
        fs::write(stage.path.join(name), contents)?;
    }
    stage.replace("node_modules")?;
    for (name, _) in updates {
        stage.replace(name)?;
    }
    stage.moves.clear();
    Ok(true)
}

#[test]
fn failed_swap_restores_previous_files() {
    let root = Stage::new().unwrap();
    let original = root.path.join("manifest");
    fs::write(&original, "old").unwrap();
    {
        let mut stage = Stage::new().unwrap();
        let replacement = stage.path.join("replacement");
        fs::write(&replacement, "new").unwrap();
        stage
            .rename(original.clone(), stage.path.join("backup"))
            .unwrap();
        stage.rename(replacement, original.clone()).unwrap();
        assert!(stage
            .rename(stage.path.join("missing"), root.path.join("lock"))
            .is_err());
    }
    assert_eq!(fs::read_to_string(original).unwrap(), "old");
}
