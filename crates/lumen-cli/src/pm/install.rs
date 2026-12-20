//! Build links in a sibling directory, then swap the tree and metadata together.
use super::{store, Dependencies, Graph, Result};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

fn links(modules: &Path, deps: &Dependencies, prefix: &str) -> Result<()> {
    for (name, version) in deps {
        let dest = modules.join(name);
        fs::create_dir_all(dest.parent().unwrap())?;
        let id = format!("{}@{version}", name.replace('/', "+"));
        let scope = if name.starts_with('@') { ".." } else { "" };
        let target = Path::new(scope)
            .join(prefix)
            .join(id)
            .join("node_modules")
            .join(name);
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

pub(super) fn apply(graph: &Graph, offline: bool, updates: Vec<(&str, String)>) -> Result<()> {
    let modules = Path::new("node_modules");
    if let Ok(meta) = modules.symlink_metadata() {
        if !meta.is_dir()
            || (!modules.join(".lumen/installed").is_file()
                && fs::read_dir(modules)?.next().is_some())
        {
            return Err("unmanaged node_modules. Move it aside before installing".into());
        }
    }
    let mut stage = Stage::new()?;
    let tree = stage.path.join(modules);
    let virtual_store = tree.join(".lumen");
    fs::create_dir_all(&virtual_store)?;
    for (id, pkg) in &graph.packages {
        let (name, _) = id.rsplit_once('@').unwrap();
        let local = virtual_store.join(id.replace('/', "+")).join(modules);
        store::install(&pkg.tarball, &pkg.integrity, &local.join(name), offline)
            .map_err(|e| format!("installing {id}: {e}"))?;
        links(&local, &pkg.deps, "../..")?;
    }
    links(&tree, &graph.pins, ".lumen")?;
    fs::write(virtual_store.join("installed"), "v1\n")?;
    for (name, contents) in &updates {
        fs::write(stage.path.join(name), contents)?;
    }
    stage.replace("node_modules")?;
    for (name, _) in updates {
        stage.replace(name)?;
    }
    stage.moves.clear();
    Ok(())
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
