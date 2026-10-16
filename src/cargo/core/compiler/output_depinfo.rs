//! dep-info files for external build system integration.
//! See [`output_depinfo`] for more.

use cargo_util::paths::normalize_path;
use std::collections::{BTreeSet, HashSet};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

// Modified for Wafer: reuse input collection, with native literal Make output and safety.
use super::{BuildRunner, CompilerRef, FileFlavor, Unit, UnitTargetData, fingerprint};
use crate::util::{CargoResult, internal};
use anyhow::Context as _;
use cargo_util::paths;
use tracing::debug;

/// Bacially just normalizes a given path and converts it to a string.
fn render_filename<P: AsRef<Path>>(
    path: P,
    basedir: Option<&str>,
    native: bool,
    target: bool,
) -> CargoResult<String> {
    if native {
        let path = path.as_ref();
        // Do not cancel symlink/.. components; native sidecars preserve disk aliases.
        let path = basedir
            .and_then(|base| path.strip_prefix(base).ok())
            .unwrap_or(path);
        return escape_native_path(path, target);
    }
    fn wrap_path(path: &Path) -> CargoResult<String> {
        path.to_str()
            .ok_or_else(|| internal(format!("path `{:?}` not utf-8", path)))
            .map(|f| f.replace(" ", "\\ "))
    }

    let path = path.as_ref();
    if let Some(basedir) = basedir {
        let norm_path = normalize_path(path);
        let norm_basedir = normalize_path(basedir.as_ref());
        match norm_path.strip_prefix(norm_basedir) {
            Ok(relpath) => wrap_path(relpath),
            _ => wrap_path(path),
        }
    } else {
        wrap_path(path)
    }
}

/// Collects all dependencies of the `unit` for the output dep info file.
///
/// Dependencies will be stored in `deps`, including:
///
/// * dependencies from [fingerprint dep-info]
/// * paths from `rerun-if-changed` build script instruction
/// * ...and traverse transitive dependencies recursively
///
/// [fingerprint dep-info]: super::fingerprint#fingerprint-dep-info-files
fn add_deps_for_unit<T: UnitTargetData>(
    deps: &mut BTreeSet<PathBuf>,
    build_runner: &mut BuildRunner<'_, '_, T>,
    unit: &Unit,
    visited: &mut HashSet<Unit>,
) -> CargoResult<()> {
    if !visited.insert(unit.clone()) {
        return Ok(());
    }

    // units representing the execution of a build script don't actually
    // generate a dep info file, so we just keep on going below
    if !unit.mode.is_run_custom_build() {
        // Add dependencies from rustc dep-info output (stored in fingerprint directory)
        let dep_info_loc = fingerprint::dep_info_loc(build_runner, unit);
        let build_root = if matches!(
            build_runner.bcx.target_data.compiler(),
            CompilerRef::Sioxc(_)
        ) {
            build_runner.bcx.ws.build_dir().into_path_unlocked()
        } else {
            build_runner.files().host_root().into()
        };
        if let Some(paths) =
            fingerprint::parse_dep_info(unit.pkg.root(), &build_root, &dep_info_loc)?
        {
            for path in paths.files.into_keys() {
                deps.insert(path);
            }
        } else {
            debug!(
                "can't find dep_info for {:?} {}",
                unit.pkg.package_id(),
                unit.target
            );
            return Err(internal("dep_info missing"));
        }
    }

    // Add rerun-if-changed dependencies
    if let Some(metadata_vec) = build_runner.find_build_script_metadatas(unit) {
        for metadata in metadata_vec {
            if let Some(output) = build_runner
                .build_script_outputs
                .lock()
                .unwrap()
                .get(metadata)
            {
                for path in &output.rerun_if_changed {
                    // The paths we have saved from the unit are of arbitrary relativeness and may be
                    // relative to the crate root of the dependency.
                    let path = unit.pkg.root().join(path);
                    deps.insert(path);
                }
            }
        }
    }

    // Recursively traverse all transitive dependencies
    let unit_deps = Vec::from(build_runner.unit_deps(unit)); // Create vec due to mutable borrow.
    for dep in unit_deps {
        if dep.unit.is_local() {
            add_deps_for_unit(deps, build_runner, &dep.unit, visited)?;
        }
    }
    Ok(())
}

/// Save a `.d` dep-info file for the given unit. This is the third kind of
/// dep-info mentioned in [`fingerprint`] module.
///
/// Argument `unit` is expected to be the root unit, which will be uplifted.
///
/// Cargo emits its own dep-info files in the output directory. This is
/// only done for every "uplifted" artifact. These are intended to be used
/// with external build systems so that they can detect if Cargo needs to be
/// re-executed.
///
/// It includes all the entries from the `rustc` dep-info file, and extends it
/// with any `rerun-if-changed` entries from build scripts. It also includes
/// sources from any path dependencies. Registry dependencies are not included
/// under the assumption that changes to them can be detected via changes to
/// `Cargo.lock`.
///
/// [`fingerprint`]: super::fingerprint#dep-info-files
pub fn output_depinfo<T: UnitTargetData>(
    build_runner: &mut BuildRunner<'_, '_, T>,
    unit: &Unit,
) -> CargoResult<()> {
    let bcx = build_runner.bcx;
    let native = matches!(bcx.target_data.compiler(), CompilerRef::Sioxc(_));
    let mut inputs = BTreeSet::new();
    let mut visited = HashSet::new();
    let collected = add_deps_for_unit(&mut inputs, build_runner, unit, &mut visited);
    let success = if native {
        // Without complete inputs we cannot safely identify an output-slot source.
        collected.context("cannot collect native dependency inputs")?;
        true
    } else {
        collected.is_ok()
    };
    let basedir_string;
    let basedir = match bcx.gctx.build_config()?.dep_info_basedir.clone() {
        Some(value) => {
            basedir_string = value
                .resolve_path(bcx.gctx)
                .as_os_str()
                .to_str()
                .ok_or_else(|| anyhow::format_err!("build.dep-info-basedir path not utf-8"))?
                .to_string();
            Some(basedir_string.as_str())
        }
        None => None,
    };
    let deps = inputs
        .iter()
        .map(|f| render_filename(f, basedir, native, false))
        .collect::<CargoResult<Vec<_>>>()?;

    for output in build_runner.outputs(unit)?.iter().filter(|o| {
        !matches!(
            o.flavor,
            FileFlavor::DebugInfo | FileFlavor::Auxiliary | FileFlavor::Sbom
        )
    }) {
        if let Some(ref link_dst) = output.hardlink {
            let output_path = link_dst.with_extension("d");
            if success {
                let target_fn = render_filename(link_dst, basedir, native, true)?;
                if native {
                    let canonical =
                        |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.into());
                    let destination = canonical(&output_path);
                    anyhow::ensure!(
                        inputs
                            .iter()
                            .chain([&output.path, link_dst])
                            .all(|input| canonical(input) != destination),
                        "native aggregate dependency output {} would overwrite a source or artifact",
                        output_path.display()
                    );
                    let text = format!("{target_fn}: {}\n", deps.join(" "));
                    if paths::read(&output_path).ok().as_deref() != Some(text.as_str()) {
                        // Persist replaces the requested entry, never a symlink's unrelated target.
                        let mut temporary =
                            tempfile::NamedTempFile::new_in(output_path.parent().unwrap())?;
                        temporary.write_all(text.as_bytes())?;
                        temporary.persist(&output_path).with_context(|| {
                            format!(
                                "cannot write native dependency output {}",
                                output_path.display()
                            )
                        })?;
                    }
                    continue;
                }

                // If nothing changed don't recreate the file which could alter
                // its mtime
                if let Ok(previous) = fingerprint::parse_rustc_dep_info(&output_path) {
                    if previous
                        .files
                        .iter()
                        .map(|(path, _checksum)| path)
                        .eq(deps.iter().map(Path::new))
                    {
                        continue;
                    }
                }

                // Otherwise write it all out
                let mut outfile = BufWriter::new(paths::create(output_path)?);
                write!(outfile, "{}:", target_fn)?;
                for dep in &deps {
                    write!(outfile, " {}", dep)?;
                }
                writeln!(outfile)?;

            // dep-info generation failed, so delete output file. This will
            // usually cause the build system to always rerun the build
            // rule, which is correct if inefficient.
            } else if output_path.exists() {
                paths::remove_file(output_path)?;
            }
        }
    }
    Ok(())
}

/// Literal recipe-free Make output, not shell quoting or glob patterns.
fn escape_native_path(path: &Path, target: bool) -> CargoResult<String> {
    let path = path
        .to_str()
        .context("native dependency paths must be UTF-8")?;
    anyhow::ensure!(
        !(target && path.contains('%') && path.contains(['*', '?', '['])),
        "native dependency targets cannot combine '%' with wildcard characters"
    );
    let quoted = |character| {
        matches!(character, ' ' | '#' | ':' | ';' | '*' | '?' | '[')
            || (character == '|' && !target)
            || (character == '%' && target)
    };
    let wildcard = path.contains(['*', '?', '[']);
    let mut escaped = String::new();
    let mut characters = path.chars().peekable();
    while let Some(character) = characters.next() {
        match character {
            '\t' | '\n' | '\r' | '\0' | '=' => {
                anyhow::bail!("unrepresentable native dependency path {path:?}")
            }
            '\\' => {
                let mut count = 1;
                while characters.peek() == Some(&'\\') {
                    characters.next();
                    count += 1;
                }
                // Make's wildcard expansion consumes another backslash quoting level.
                if wildcard {
                    count *= 2;
                }
                let count = if characters.peek() == Some(&';') {
                    4 * count
                } else if characters.peek().is_none_or(|&next| quoted(next)) {
                    2 * count
                } else {
                    count
                };
                escaped.extend(std::iter::repeat_n('\\', count));
            }
            // Recipe-free rules pass semicolon quoting through two Make parser stages.
            ';' => escaped.push_str("\\\\\\;"),
            character if quoted(character) => {
                escaped.push('\\');
                escaped.push(character);
            }
            '$' => escaped.push_str("$$"),
            _ => escaped.push(character),
        }
    }
    Ok(escaped)
}

#[cfg(test)]
mod tests;
