//! Native Sioxc work, using Cargo's existing executor, input cache and artifact handling.

use super::{
    BuildContext, BuildRunner, CompileMode, CompilerRef, Executor, JobState, MessageFormat,
    OutputOptions, SioxcTargetData, Unit, UnitTargetData, Work, fingerprint, on_stderr_line,
    on_stdout_line,
};
use crate::core::{PackageId, Target};
use crate::util::{CargoResult, hash_u64};
use anyhow::Context as _;
use cargo_util::paths;
use cargo_util_schemas::manifest::TomlDebugInfo;
use std::{
    collections::{BTreeSet, HashSet},
    ffi::OsString,
    fs,
    path::PathBuf,
    sync::Arc,
};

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
        matches!(
            unit.mode,
            CompileMode::Build | CompileMode::Test | CompileMode::Check { test: false }
        ),
        "unsupported Sioxc compilation mode"
    );
    anyhow::ensure!(
        !bcx.build_config.build_plan && !bcx.build_config.dry_run,
        "Sioxc native work does not implement build-plan/dry-run execution"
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

/// What Sioxc calls a library: its library name. A build may have two of one name, such as
/// two versions of a package, and then the version tells their modules apart.
pub(super) fn crate_name<T: UnitTargetData>(bcx: &BuildContext<'_, '_, T>, unit: &Unit) -> String {
    let name = unit.target.crate_name();
    let own = unit.pkg.package_id();
    let mut others = (bcx.unit_graph.keys())
        .filter(|other| other.target.is_lib() && other.target.crate_name() == name)
        .map(|other| other.pkg.package_id())
        .filter(|other| *other != own)
        .peekable();
    if others.peek().is_none() {
        return name;
    }
    let version = own.version().to_string();
    let source = if others.any(|other| other.version() == own.version()) {
        // The same version, from two places.
        let place = hash_u64(own.stable_hash(bcx.ws.root()));
        format!("_{place:016x}")
    } else {
        String::new()
    };
    let version = version.replace(|c: char| !c.is_ascii_alphanumeric(), "_");
    format!("{name}_{version}{source}")
}

/// The file that the unit of a library writes for those who use it.
fn compiled_library(
    runner: &BuildRunner<'_, '_, SioxcTargetData>,
    unit: &Unit,
) -> CargoResult<PathBuf> {
    let outputs = runner.outputs(unit)?;
    // Alone from a check, or after the object of a build.
    let library = outputs.last().context("a library without an artifact")?;
    Ok(library.path.clone())
}

/// The compiled libraries of a unit.
#[derive(Default)]
pub(super) struct Libraries {
    /// By the name the unit has for each: its library name, or the key of a renamed
    /// dependency (`serial = { package = "my-uart" }`).
    pub(super) direct: BTreeSet<(String, PathBuf)>,
    /// Where those that the libraries use themselves are, as for rustc.
    pub(super) directories: BTreeSet<PathBuf>,
}

/// Each library that `unit` depends on was compiled, once, by its own unit.
pub(super) fn libraries(
    runner: &BuildRunner<'_, '_, SioxcTargetData>,
    unit: &Unit,
) -> CargoResult<Libraries> {
    let mut found = Libraries::default();
    let mut seen = HashSet::new();
    let mut pending: Vec<(&super::UnitDep, bool)> = (runner.unit_deps(unit).iter())
        .map(|dependency| (dependency, true))
        .collect();
    while let Some((edge, direct)) = pending.pop() {
        let dependency = &edge.unit;
        if !dependency.target.is_lib() || (!direct && !seen.insert(dependency)) {
            continue;
        }
        let library = compiled_library(runner, dependency)?;
        if direct {
            let name = edge.extern_crate_name.to_string();
            found.direct.insert((name, library));
        } else {
            let directory = library.parent().expect("a file in a directory");
            found.directories.insert(directory.to_path_buf());
        }
        pending.extend((runner.unit_deps(dependency).iter()).map(|edge| (edge, false)));
    }
    Ok(found)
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
    let library = unit.target.is_lib() && unit.mode == CompileMode::Build;
    let outputs = runner.outputs(unit)?;
    let output = outputs
        .first()
        .context("Sioxc native work requires a compiler-owned artifact")?
        .path
        .clone();
    // A library that is built for itself too: Sioxc puts its compiled form
    // beside the object.
    let artifacts: Vec<_> = outputs.iter().map(|output| output.path.clone()).collect();
    anyhow::ensure!(
        artifacts
            .iter()
            .all(|path| path.with_extension("") == output.with_extension("")),
        "Sioxc artifacts of one unit differ in more than their extension"
    );
    let mut replaced = artifacts.clone();
    if library && artifacts.len() == 1 {
        // An object of an earlier build is out of date with what is compiled now.
        let CompilerRef::Sioxc(compiler) = runner.bcx.target_data.compiler() else {
            anyhow::bail!("Sioxc native work requires Sioxc");
        };
        let object = compiler.output_filename(&output, unit.mode, runner.bcx.gctx)?;
        replaced.push(output.with_file_name(object));
    }
    let raw = output.with_extension("d");
    let mut command = runner.compilation.compiler_process(
        unit,
        runner.is_primary_package(unit),
        runner.bcx.ws.is_member(&unit.pkg),
    )?;
    let used = libraries(runner, unit)?;
    let check = matches!(unit.mode, CompileMode::Check { .. });
    command
        .arg(source)
        .arg(match (check || library, outputs.len()) {
            (true, 1) => "--emit=metadata",
            (true, _) => "--emit=object,metadata",
            (false, _) => "--emit=object",
        })
        .arg("--out")
        .arg(&output)
        .arg("--dep-info")
        .arg(&raw)
        // Wafer renders or forwards each diagnostic itself, as Cargo does
        // rustc's (`on_stderr_line`).
        .arg("--error-format=json");
    for (name, path) in used.direct {
        let mut library = OsString::from(name + "=");
        library.push(path);
        command.arg("--extern").arg(library);
    }
    for path in used.directories {
        let mut directory = OsString::from("dependency=");
        directory.push(path);
        command.arg("-L").arg(directory);
    }
    if library || (check && unit.target.is_lib()) {
        let metadata = runner.files().metadata(unit).c_metadata();
        command
            .arg("--crate-name")
            .arg(crate_name(runner.bcx, unit))
            .arg("-C")
            .arg(format!("metadata={metadata}"));
    }
    if library {
        command.arg("--crate-type").arg("lib");
    }
    // Enabled features reach `#[cfg(feature = "..")]` exactly as for rustc.
    command.args(&super::features_args(unit));
    if debug_build(unit) == Some(true)
        && !check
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
    let package_name = unit.pkg.name();
    let exec = Arc::clone(exec);
    let compile = Work::new(move |state| {
        for path in replaced.iter().chain([&raw]) {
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
        )
        // Cargo's summary for a failed rustc, from the diagnostics counted.
        .map_err(|error| {
            if options.errors_seen == 0 {
                error
            } else {
                super::verbose_if_simple_exit_code(error)
            }
        })
        .with_context(|| {
            let warnings = match options.warnings_seen {
                0 => String::new(),
                1 => "; 1 warning emitted".to_string(),
                count => format!("; {count} warnings emitted"),
            };
            let errors = match options.errors_seen {
                0 => String::new(),
                1 => " due to 1 previous error".to_string(),
                count => format!(" due to {count} previous errors"),
            };
            let name = super::descriptive_pkg_name(&package_name, &target, &mode);
            format!("could not compile {name}{errors}{warnings}")
        })?;
        for path in &artifacts {
            let metadata = fs::metadata(path)?;
            anyhow::ensure!(
                metadata.is_file() && metadata.len() > 0,
                "Sioxc did not produce a nonempty regular artifact"
            );
        }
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

/// One line of Sioxc's stderr: a JSON diagnostic (`--error-format=json`) is
/// printed as its `rendered` text for human output, or wrapped as a
/// `compiler-message` for `--message-format json`; other lines pass through.
/// Returns whether the line is cached for replay.
pub(super) fn on_diagnostic_line(
    state: &JobState<'_, '_>,
    line: &str,
    package_id: PackageId,
    manifest_path: &std::path::Path,
    target: &Target,
    options: &mut OutputOptions,
) -> CargoResult<bool> {
    #[derive(serde::Deserialize)]
    struct Diagnostic {
        #[serde(rename = "$message_type")]
        message_type: String,
        severity: String,
        rendered: String,
        suggestions: Vec<Suggestion>,
        primary: Option<Location>,
    }
    #[derive(serde::Deserialize)]
    struct Location {
        file_name: Option<String>,
        line_start: Option<u64>,
        column_start: Option<u64>,
    }
    #[derive(serde::Deserialize)]
    struct Suggestion {
        applicability: String,
    }
    let diagnostic = match serde_json::from_str::<Diagnostic>(line) {
        Ok(diagnostic) if diagnostic.message_type == "diagnostic" => diagnostic,
        _ => {
            state.stderr(line.to_string())?;
            return Ok(true);
        }
    };
    if !options.show_diagnostics {
        return Ok(true);
    }
    match diagnostic.severity.as_str() {
        "warning" => options.warnings_seen += 1,
        "error" => options.errors_seen += 1,
        _ => {}
    }
    match options.format {
        MessageFormat::Human
        | MessageFormat::Short
        | MessageFormat::Json {
            render_diagnostics: true,
            ..
        } => {
            let mut rendered = diagnostic.rendered;
            if options.format == MessageFormat::Short {
                // rustc's short form: `file:line:column: headline`.
                rendered.truncate(rendered.find('\n').unwrap_or(rendered.len()));
                if let Some(Location {
                    file_name: Some(file),
                    line_start: Some(line),
                    column_start: Some(column),
                }) = diagnostic.primary
                {
                    rendered = format!("{file}:{line}:{column}: {rendered}");
                }
            }
            if rendered.ends_with('\n') {
                rendered.pop();
            }
            let fixable = diagnostic
                .suggestions
                .iter()
                .any(|suggestion| suggestion.applicability == "MachineApplicable");
            state.emit_diag(&diagnostic.severity, rendered, fixable)?;
        }
        MessageFormat::Json { .. } => {
            let message = crate::util::machine_message::FromCompiler {
                package_id: package_id.to_spec(),
                manifest_path,
                target,
                message: serde_json::value::RawValue::from_string(line.to_string())?,
            };
            state.stdout(crate::util::machine_message::Message::to_json_string(
                &message,
            ))?;
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests;
