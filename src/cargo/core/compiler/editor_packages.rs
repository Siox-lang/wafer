//! `siox-packages.json` in the target directory: the compiled libraries of each package,
//! as the last build that had the package gave them to Sioxc. The language server finds
//! the file from the document that is open, so an editor needs no settings.

use super::{BuildRunner, SioxcTargetData, sioxc};
use crate::util::CargoResult;
use cargo_util::paths;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const FILE: &str = "siox-packages.json";

#[derive(Default, Serialize, Deserialize)]
struct Packages {
    packages: Vec<Package>,
}

/// What the language server takes for the documents below `directory`.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Package {
    directory: PathBuf,
    libraries: Vec<Library>,
    library_directories: BTreeSet<PathBuf>,
    cfg: BTreeSet<String>,
}

#[derive(Serialize, Deserialize)]
struct Library {
    name: String,
    path: PathBuf,
}

/// The packages of this build: what all their targets use.
fn of_build(runner: &BuildRunner<'_, '_, SioxcTargetData>) -> CargoResult<Vec<Package>> {
    let mut found: BTreeMap<&Path, (BTreeMap<_, PathBuf>, BTreeSet<_>, BTreeSet<_>)> =
        BTreeMap::new();
    for unit in runner.bcx.unit_graph.keys() {
        let (libraries, directories, cfg) = found.entry(unit.pkg.root()).or_default();
        let used = sioxc::libraries(runner, unit)?;
        for (name, path) in used.direct {
            // One that is built twice, with other features: the same one each time.
            let chosen = libraries.entry(name).or_insert_with(|| path.clone());
            if path < *chosen {
                *chosen = path;
            }
        }
        directories.extend(used.directories);
        cfg.extend((unit.features.iter()).map(|feature| format!("feature=\"{feature}\"")));
    }
    let packages = found.into_iter();
    Ok(packages
        .map(
            |(directory, (libraries, library_directories, cfg))| Package {
                directory: directory.to_path_buf(),
                libraries: (libraries.into_iter())
                    .map(|(name, path)| Library { name, path })
                    .collect(),
                library_directories,
                cfg,
            },
        )
        .collect())
}

/// Bring the file up to date before anything is compiled: a program with an error is one
/// that an editor needs it for.
pub(super) fn write(runner: &BuildRunner<'_, '_, SioxcTargetData>) -> CargoResult<()> {
    let ws = runner.bcx.ws;
    let path = ws.target_dir().into_path_unlocked().join(FILE);
    let mut packages = of_build(runner)?;
    let written = paths::mtime(&path).ok();
    let old = std::fs::read(&path).unwrap_or_default();
    let old: Packages = serde_json::from_slice(&old).unwrap_or_default();
    for old in old.packages {
        let Some(new) = (packages.iter_mut()).find(|new| new.directory == old.directory) else {
            // Not in this build (`-p`).
            if old.directory.exists() {
                packages.push(old);
            }
            continue;
        };
        // A check has no `[dev-dependencies]`. Those of an earlier test stay, unless the
        // manifest changed: they may be gone from it.
        let manifest = new.directory.join("Wafer.toml");
        if paths::mtime(&manifest).ok() >= written {
            continue;
        }
        for library in old.libraries {
            let known = new.libraries.iter().any(|new| new.name == library.name);
            if !known && library.path.exists() {
                new.libraries.push(library);
            }
        }
        new.library_directories.extend(old.library_directories);
        new.libraries.sort_by(|a, b| a.name.cmp(&b.name));
    }
    packages.sort_by(|a, b| a.directory.cmp(&b.directory));
    let text = serde_json::to_string_pretty(&Packages { packages })?;
    if paths::read(&path).is_ok_and(|old| old == text) {
        return Ok(());
    }
    paths::write_atomic(&path, text)
}
