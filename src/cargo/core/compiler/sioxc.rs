//! Native Sioxc work, using Cargo's existing executor, input cache and artifact handling.

use super::{
    BuildContext, BuildRunner, CompileMode, Executor, MessageFormat, OutputOptions,
    SioxcTargetData, Unit, UnitTargetData, Work, fingerprint, on_stderr_line, on_stdout_line,
};
use crate::util::CargoResult;
use cargo_util::paths;
use cargo_util_schemas::manifest::TomlDebugInfo;
use std::{collections::HashSet, ffi::OsString, fs, sync::Arc};

/// Only forward known compiler options; Wafer owns all source/output/mode arguments.
pub(super) fn validate_flags(flags: &[String], mode: CompileMode) -> CargoResult<()> {
    let mut flags = flags.iter();
    while let Some(flag) = flags.next() {
        anyhow::ensure!(!flag.contains('\0'), "NUL in Sioxc flags");
        if matches!(flag.as_str(), "-g" | "--debug" | "-v" | "--verbose") {
            continue;
        }
        let (name, inline) = if flag.starts_with("--") {
            flag.split_once('=')
                .map_or((flag.as_str(), None), |(name, value)| (name, Some(value)))
        } else if flag.len() >= 2 && matches!(&flag.as_bytes()[..2], b"-A" | b"-W" | b"-D" | b"-F")
        {
            let (name, value) = flag.split_at(2);
            (
                name,
                (!value.is_empty()).then_some(value.strip_prefix('=').unwrap_or(value)),
            )
        } else {
            (flag.as_str(), None)
        };
        anyhow::ensure!(
            matches!(
                name,
                "--std"
                    | "--top"
                    | "--allow"
                    | "--warn"
                    | "--deny"
                    | "--forbid"
                    | "-A"
                    | "-W"
                    | "-D"
                    | "-F"
            ),
            "Sioxc flag {flag:?} is unsupported or owned by Wafer (source, output, dependency info and mode/query flags)"
        );
        anyhow::ensure!(
            name != "--top" || mode != CompileMode::Test,
            "Sioxc --top does not select native test entities"
        );
        let value = inline.or_else(|| flags.next().map(String::as_str));
        anyhow::ensure!(
            value.is_some_and(|value| !value.is_empty()
                && !value.contains('\0')
                && (inline.is_some() || !value.starts_with('-'))),
            "missing or invalid value for Sioxc {name}"
        );
    }
    Ok(())
}

pub(super) fn validate<T: UnitTargetData>(
    bcx: &BuildContext<'_, '_, T>,
    unit: &Unit,
) -> CargoResult<()> {
    validate_flags(&unit.rustflags, unit.mode)?;
    anyhow::ensure!(
        matches!(unit.mode, CompileMode::Build | CompileMode::Test),
        "unsupported Sioxc compilation mode"
    );
    anyhow::ensure!(
        !bcx.build_config.build_plan && !bcx.build_config.dry_run,
        "Sioxc native work does not implement build-plan/dry-run execution"
    );
    anyhow::ensure!(
        matches!(bcx.build_config.message_format, MessageFormat::Human),
        "Sioxc native work currently supports human diagnostics only"
    );
    anyhow::ensure!(
        bcx.gctx.warning_handling()? == crate::util::context::WarningHandling::Warn,
        "Sioxc build.warnings policies require structured diagnostics; use native lint flags instead"
    );
    anyhow::ensure!(
        debug_build(unit).is_some(),
        "Sioxc supports two profile shapes: opt-level=0 with full debug info (dev: `--debug`) \
         or an optimizing opt-level without debug info (release); other combinations need compiler support"
    );
    anyhow::ensure!(
        unit.profile.codegen_backend.is_none()
            && unit.profile.codegen_units.is_none()
            && unit.profile.split_debuginfo.is_none()
            && !unit.profile.rpath
            && unit.profile.rustflags.is_empty()
            && unit.profile.trim_paths.is_none(),
        "Sioxc does not support Rust-specific backend/codegen/profile flags"
    );
    Ok(())
}

/// `Some(true)` for a debug build (`--debug`: Siox DWARF, no optimization),
/// `Some(false)` for an optimized one without debug info (Sioxc's default),
/// `None` for a profile Sioxc cannot express.
fn debug_build(unit: &Unit) -> Option<bool> {
    match (
        unit.profile.opt_level.as_str() == "0",
        unit.profile.debuginfo.into_inner(),
    ) {
        (true, TomlDebugInfo::Full) => Some(true),
        (false, TomlDebugInfo::None) => Some(false),
        _ => None,
    }
}

/// Prepare real native compilation; the common pipeline owns fingerprints and uplift.
pub(crate) fn prepare(
    runner: &mut BuildRunner<'_, '_, SioxcTargetData>,
    unit: &Unit,
    exec: &Arc<dyn Executor>,
) -> CargoResult<Work> {
    validate(runner.bcx, unit)?;
    let source = unit
        .target
        .src_path()
        .path()
        .ok_or_else(|| anyhow::anyhow!("Sioxc requires a source file"))?;
    let outputs = runner.outputs(unit)?;
    anyhow::ensure!(
        outputs.len() == 1,
        "Sioxc native work requires one compiler-owned artifact"
    );
    let output = outputs[0].path.clone();
    let raw = output.with_extension("d");
    let mut command = runner.compilation.compiler_process(
        unit,
        runner.is_primary_package(unit),
        runner.bcx.ws.is_member(&unit.pkg),
    )?;
    // Every transitive library dependency is supplied as source by its own
    // library name: Sioxc checks the name against the file's `module` line and
    // finds the library's submodules beside its root. Unlike rustc's `-L`,
    // dependencies of dependencies must be named too.
    // Each dependency is compiled under its own features (`--module-cfg`),
    // as rustc compiles each crate under its own `--cfg`.
    let mut modules = Vec::new();
    let mut module_cfgs = Vec::new();
    let mut seen = HashSet::new();
    let mut pending: Vec<&super::UnitDep> = runner.unit_deps(unit).iter().collect();
    while let Some(edge) = pending.pop() {
        let dependency = &edge.unit;
        if !dependency.target.is_lib() {
            continue;
        }
        // A Siox library's name is the `module` line in its source, so a
        // dependent cannot refer to it under another name.
        anyhow::ensure!(
            edge.extern_crate_name.as_str() == dependency.target.crate_name(),
            "dependency `{}` is renamed to `{}`, but a Siox library is named by its `module` \
             declaration; depend on it under its own name `{}`",
            dependency.pkg.name(),
            edge.extern_crate_name,
            dependency.target.crate_name()
        );
        if !seen.insert(dependency.clone()) {
            continue;
        }
        if let Some(path) = dependency.target.src_path().path() {
            let name = dependency.target.crate_name();
            let mut module = OsString::from(&name);
            module.push("=");
            module.push(path);
            modules.push(module);
            for feature in &dependency.features {
                module_cfgs.push(OsString::from(format!("{name}=feature=\"{feature}\"")));
            }
        }
        pending.extend(runner.unit_deps(dependency).iter());
    }
    modules.sort();
    modules.dedup();
    module_cfgs.sort();
    module_cfgs.dedup();
    command
        .arg(source)
        .arg("--emit=object")
        .arg("--out")
        .arg(&output)
        .arg("--dep-info")
        .arg(&raw);
    for module in modules {
        command.arg("--module").arg(module);
    }
    for option in module_cfgs {
        command.arg("--module-cfg").arg(option);
    }
    if unit.target.is_lib() && unit.mode == CompileMode::Build {
        command.arg("--crate-type").arg("lib");
    }
    // Enabled features reach `#[cfg(feature = "..")]` exactly as for rustc.
    command.args(&super::features_args(unit));
    if debug_build(unit) == Some(true)
        && !unit
            .rustflags
            .iter()
            .any(|flag| matches!(flag.as_str(), "--debug" | "-g"))
    {
        command.arg("--debug");
    }
    command
        .args(&unit.rustflags)
        .inherit_jobserver(&runner.jobserver);
    if unit.mode == CompileMode::Test {
        command.arg("--test");
    }
    let encoded = fingerprint::dep_info_loc(runner, unit);
    let directory = runner.files().fingerprint_dir(unit);
    let package = unit.pkg.root().to_path_buf();
    let cwd = command.get_cwd().unwrap().to_path_buf();
    let build = runner.bcx.ws.build_dir().into_path_unlocked();
    let environment = Arc::clone(runner.bcx.gctx.env_config()?);
    let mut options = OutputOptions::new(runner, unit);
    let target = unit.target.clone();
    let package_id = unit.pkg.package_id();
    let manifest = unit.pkg.manifest_path().to_path_buf();
    let mode = unit.mode;
    let exec = Arc::clone(exec);
    let compile = Work::new(move |state| {
        for path in [&output, &raw] {
            match fs::remove_file(path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        state.running(&command);
        let timestamp = paths::set_invocation_time(&directory)?;
        exec.exec(
            &command,
            package_id,
            &target,
            mode,
            &mut |line| on_stdout_line(state, line, package_id, &target),
            &mut |line| on_stderr_line(state, line, package_id, &manifest, &target, &mut options),
        )?;
        let metadata = fs::metadata(&output)?;
        anyhow::ensure!(
            metadata.is_file() && metadata.len() > 0,
            "Sioxc did not produce a nonempty regular artifact"
        );
        fingerprint::translate_dep_info(
            &raw,
            &encoded,
            &cwd,
            &package,
            &build,
            &command,
            true,
            &environment,
            if mode == CompileMode::Test {
                fingerprint::DepInfoFormat::SioxcNativeTest
            } else {
                fingerprint::DepInfoFormat::Sioxc
            },
        )?;
        paths::set_file_time_no_err(&encoded, timestamp);
        Ok(())
    });
    Ok(compile)
}

#[cfg(test)]
mod tests;
