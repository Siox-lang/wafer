use super::*;
use crate::core::compiler::{DefaultExecutor, UnitInterner, UserIntent, output_depinfo};
use crate::core::{Shell, Target};
use crate::ops::{CompileFilter, CompileOptions, create_sioxc_bcx};
use crate::util::GlobalContext;
use std::{
    ffi::OsString,
    path::Path,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

#[test]
fn flags_forward_only_supported_semantic_options_and_preserve_value_boundaries() {
    for flags in [
        vec![
            "--std",
            "a directory",
            "--top=First",
            "-Dwarnings",
            "-A",
            "unused_signal",
            "--verbose",
        ],
        vec![
            "--std=-leading-dash",
            "--allow=warnings",
            "-g",
            "-W=unused_signal",
            "--forbid",
            "warnings",
        ],
        vec![],
    ] {
        validate_flags(
            &flags.into_iter().map(String::from).collect::<Vec<_>>(),
            CompileMode::Build,
        )
        .unwrap();
    }
    for flags in [
        vec!["--out=outside"],
        vec!["-ooutside"],
        vec!["--dep-info", "outside"],
        vec!["--emit=metadata"],
        vec!["--print=file-names"],
        vec!["--test"],
        vec!["-V"],
        vec!["--help"],
        vec!["--"],
        vec!["other.siox"],
        vec!["-Copt-level=3"],
        vec!["--unknown"],
        vec!["--std"],
        vec!["--std="],
        vec!["--std", "--out"],
        vec!["-D="],
        vec!["--allow", ""],
        vec!["--std=bad\0path"],
    ] {
        let flags = flags.into_iter().map(String::from).collect::<Vec<_>>();
        assert!(
            validate_flags(&flags, CompileMode::Build).is_err(),
            "{flags:?}"
        );
    }
    assert!(validate_flags(&["--top=First".into()], CompileMode::Test).is_err());
}

fn tool(name: &str) -> String {
    #[allow(clippy::disallowed_methods)]
    std::env::var(name).unwrap_or_else(|_| panic!("set {name}"))
}

fn fixture(root: &Path, extra: &[String]) -> GlobalContext {
    fs::create_dir_all(root.join("rtl")).unwrap();
    fs::write(root.join("Wafer.toml"), "[package]\nname='device'\nversion='1.0.0'\nautolib=false\n[[bin]]\nname='chip'\npath='rtl/chip.siox'\n").unwrap();
    fs::write(root.join("rtl/chip.siox"), "module chip; entity First { value: integer out } impl First { value = 7; } entity Second { value: integer out } impl Second { value = 9; }\n").unwrap();
    configured_context(root, extra)
}

fn configured_context(root: &Path, extra: &[String]) -> GlobalContext {
    let mut context = GlobalContext::new_wafer(Shell::new(), root.into(), root.join("home"));
    context.set_search_stop_path(root);
    let mut flags = vec![
        "--std".to_owned(),
        tool("WAFER_TEST_STD"),
        "--top=First".into(),
        "-Awarnings".into(),
    ];
    flags.extend_from_slice(extra);
    context.set_env(
        [
            ("SIOXC".into(), tool("WAFER_TEST_SIOXC")),
            ("WAFER_ENCODED_SIOXCFLAGS".into(), flags.join("\u{1f}")),
            ("RUSTC".into(), "must-not-run-rustc".into()),
        ]
        .into(),
    );
    context
}

#[derive(Default)]
struct NativeExecutor {
    invocations: Mutex<Vec<Vec<OsString>>>,
    force: AtomicBool,
    replace_with_directory: AtomicBool,
    inputs: Mutex<Vec<Option<OsString>>>,
}

impl Executor for NativeExecutor {
    fn exec(
        &self,
        command: &cargo_util::ProcessBuilder,
        id: crate::core::PackageId,
        target: &Target,
        mode: CompileMode,
        stdout: &mut dyn FnMut(&str) -> CargoResult<()>,
        stderr: &mut dyn FnMut(&str) -> CargoResult<()>,
    ) -> CargoResult<()> {
        assert_eq!(
            command.get_env("WAFER_CRATE_NAME").unwrap(),
            target.crate_name().as_str()
        );
        self.inputs
            .lock()
            .unwrap()
            .push(command.get_env("WAFER_TEST_NATIVE_INPUT"));
        self.invocations
            .lock()
            .unwrap()
            .push(command.get_args().cloned().collect());
        DefaultExecutor.exec(command, id, target, mode, stdout, stderr)?;
        if self.replace_with_directory.load(Ordering::SeqCst) {
            // Fault injection after real codegen: process success alone is not an artifact.
            let mut args = command.get_args();
            let output = args
                .find(|arg| *arg == "--out")
                .and_then(|_| args.next())
                .unwrap();
            fs::remove_file(output)?;
            fs::create_dir(output)?;
        }
        Ok(())
    }
    fn force_rebuild(&self, _unit: &Unit) -> bool {
        self.force.load(Ordering::SeqCst)
    }
}

#[test]
#[ignore = "requires actual WAFER_TEST_SIOXC and WAFER_TEST_STD"]
fn shared_compile_entry_uses_real_target_flags_sidecars_and_uplift_on_dirty_and_fresh_jobs() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let context = fixture(root, &[]);
    let ws = crate::core::Workspace::new(&root.join("Wafer.toml"), &context).unwrap();
    let mut options = CompileOptions::new(&context, UserIntent::Build).unwrap();
    options.build_config.jobs = 1;
    options.build_config.export_dir = Some(root.join("export"));
    options.filter = CompileFilter::single_bin("chip".into());
    let interner = UnitInterner::new();
    let bcx = create_sioxc_bcx(&ws, &options, &interner).unwrap();
    let recorded = Arc::new(NativeExecutor::default());
    let executor: Arc<dyn Executor> = recorded.clone();
    let built = BuildRunner::new(&bcx).unwrap().compile(&executor).unwrap();
    assert!(built.binaries.is_empty() && built.tests.is_empty());
    assert_eq!(built.objects.len(), 1);
    let object = &built.objects[0].path;
    let uplift = root.join("target/debug/chip.o");
    let export = root.join("export/chip.o");
    assert!(fs::metadata(object).unwrap().len() > 0);
    assert_eq!(fs::read(object).unwrap(), fs::read(&uplift).unwrap());
    assert_eq!(fs::read(object).unwrap(), fs::read(&export).unwrap());
    let invocations = recorded.invocations.lock().unwrap();
    assert_eq!(invocations.len(), 1);
    assert_eq!(invocations[0][0], root.join("rtl/chip.siox"));
    for flag in [
        "--debug",
        "--top=First",
        "-Awarnings",
        "--emit=object",
        "--dep-info",
    ] {
        assert!(
            invocations[0].iter().any(|arg| arg == flag),
            "missing {flag}"
        );
    }
    assert!(
        invocations[0]
            .windows(2)
            .any(|args| args == [OsString::from("--std"), tool("WAFER_TEST_STD").into()])
    );
    drop(invocations);
    let raw = object.with_extension("d");
    assert!(raw.is_file());
    let mtime = paths::mtime(object).unwrap();
    fs::remove_file(&uplift).unwrap();
    fs::remove_file(&export).unwrap();
    BuildRunner::new(&bcx).unwrap().compile(&executor).unwrap();
    assert_eq!(
        recorded.invocations.lock().unwrap().len(),
        1,
        "fresh job recompiled"
    );
    assert_eq!(paths::mtime(object).unwrap(), mtime);
    assert!(
        uplift.is_file() && export.is_file(),
        "fresh job did not restore artifacts"
    );
    recorded.force.store(true, Ordering::SeqCst);
    BuildRunner::new(&bcx).unwrap().compile(&executor).unwrap();
    assert_eq!(recorded.invocations.lock().unwrap().len(), 2);
    recorded
        .replace_with_directory
        .store(true, Ordering::SeqCst);
    assert!(BuildRunner::new(&bcx).unwrap().compile(&executor).is_err());
    assert_eq!(recorded.invocations.lock().unwrap().len(), 3);
    assert!(object.is_dir());
    let mut probe = BuildRunner::new(&bcx).unwrap();
    probe.prepare_units().unwrap();
    probe.prepare().unwrap();
    assert!(
        fs::read(probe.files().fingerprint_file_path(&bcx.roots[0], ""))
            .unwrap()
            .is_empty()
    );
    drop(probe);
    drop(bcx);
    // Release optimizes without debug info: Sioxc's default, so no `--debug`.
    options.build_config.requested_profile = "release".into();
    recorded
        .replace_with_directory
        .store(false, Ordering::SeqCst);
    crate::ops::compile_with_exec(&ws, &options, &executor).unwrap();
    {
        let invocations = recorded.invocations.lock().unwrap();
        assert_eq!(invocations.len(), 4);
        assert!(!invocations[3].iter().any(|arg| arg == "--debug"));
    }
    assert!(root.join("target/release/chip.o").is_file());
    // Optimized code with debug info is not expressible yet: rejected before
    // the compiler runs.
    let manifest = fs::read_to_string(root.join("Wafer.toml")).unwrap();
    fs::write(
        root.join("Wafer.toml"),
        format!("{manifest}[profile.release]\ndebug = true\n"),
    )
    .unwrap();
    let ws = crate::core::Workspace::new(&root.join("Wafer.toml"), &context).unwrap();
    let error = crate::ops::compile_with_exec(&ws, &options, &executor)
        .err()
        .unwrap();
    assert!(error.to_string().contains("two profile shapes"), "{error}");
    assert_eq!(
        recorded.invocations.lock().unwrap().len(),
        4,
        "unsupported profile invoked compiler"
    );
}

#[test]
#[ignore = "requires actual WAFER_TEST_SIOXC and WAFER_TEST_STD"]
fn enabled_features_reach_sioxc_cfg() {
    // `broken` exists only without `fast`; with the default feature on, real
    // Sioxc must drop it, so a successful build proves the cfg arrived.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let context = fixture(root, &[]);
    fs::write(
        root.join("Wafer.toml"),
        "[package]\nname='device'\nversion='1.0.0'\nautolib=false\n[features]\ndefault=['fast']\nfast=[]\nwide=[]\n[[bin]]\nname='chip'\npath='rtl/chip.siox'\n",
    )
    .unwrap();
    fs::write(
        root.join("rtl/chip.siox"),
        "module chip; #[cfg(not(feature = \"fast\"))] fn broken() -> integer { return nowhere(); } \
         entity First { value: integer out } impl First { value = 7; }\n",
    )
    .unwrap();
    let ws = crate::core::Workspace::new(&root.join("Wafer.toml"), &context).unwrap();
    let mut options = CompileOptions::new(&context, UserIntent::Build).unwrap();
    options.build_config.jobs = 1;
    options.filter = CompileFilter::single_bin("chip".into());
    let interner = UnitInterner::new();
    let bcx = create_sioxc_bcx(&ws, &options, &interner).unwrap();
    let recorded = Arc::new(NativeExecutor::default());
    let executor: Arc<dyn Executor> = recorded.clone();
    BuildRunner::new(&bcx).unwrap().compile(&executor).unwrap();
    let invocations = recorded.invocations.lock().unwrap();
    assert!(
        invocations[0]
            .windows(2)
            .any(|args| args == [OsString::from("--cfg"), OsString::from("feature=\"fast\"")])
    );
    assert!(!invocations[0].iter().any(|arg| arg == "feature=\"wide\""));
}

#[test]
#[ignore = "requires actual WAFER_TEST_SIOXC and WAFER_TEST_STD"]
fn owned_output_flags_are_rejected_before_creating_native_build_layouts() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let outside = root.join("do-not-overwrite");
    fs::write(&outside, "sentinel").unwrap();
    let context = fixture(root, &["--out".into(), outside.to_string_lossy().into()]);
    let ws = crate::core::Workspace::new(&root.join("Wafer.toml"), &context).unwrap();
    let mut options = CompileOptions::new(&context, UserIntent::Build).unwrap();
    options.build_config.jobs = 1;
    let interner = UnitInterner::new();
    let bcx = create_sioxc_bcx(&ws, &options, &interner).unwrap();
    let error = match BuildRunner::new(&bcx) {
        Ok(_) => panic!("accepted output override"),
        Err(error) => error,
    };
    assert!(error.to_string().contains("owned by Wafer"));
    assert!(!root.join("target").exists());
    assert_eq!(fs::read_to_string(outside).unwrap(), "sentinel");
}

#[test]
#[ignore = "requires actual WAFER_TEST_SIOXC and WAFER_TEST_STD"]
fn native_fingerprints_track_effective_configured_environment_without_rewriting_source() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    drop(fixture(root, &[]));
    fs::create_dir_all(root.join(".wafer")).unwrap();
    let config = root.join(".wafer/config.toml");
    let changed_path = std::env::join_paths(
        std::iter::once(root.join("extra-path")).chain(std::env::split_paths(&tool("PATH"))),
    )
    .unwrap();
    let path_setting = format!(
        "\nPATH={{value={},force=true}}\n",
        serde_json::to_string(changed_path.to_str().unwrap()).unwrap()
    );
    let rows = [
        ("[env]\nWAFER_TEST_NATIVE_INPUT={value='one',force=true}\nWAFER_CRATE_NAME={value='ignored-a',force=true}\nSECOND={value='stable',force=true}\n".to_owned(), 1),
        ("[env]\nSECOND={value='stable',force=true}\nWAFER_CRATE_NAME={value='ignored-b',force=true}\nWAFER_TEST_NATIVE_INPUT={value='one',force=true}\n".to_owned(), 1),
        ("[env]\nWAFER_TEST_NATIVE_INPUT={value='two',force=true}\nSECOND={value='stable',force=true}\nWAFER_CRATE_NAME={value='ignored-b',force=true}\n".to_owned(), 2),
        ("[env]\nWAFER_CRATE_NAME={value='ignored-b',force=true}\nSECOND={value='stable',force=true}\nWAFER_TEST_NATIVE_INPUT={value='two',force=true}\n".to_owned(), 2),
    ];
    let last = format!("{}{}", rows[3].0, path_setting);
    let recorded = Arc::new(NativeExecutor::default());
    let executor: Arc<dyn Executor> = recorded.clone();
    let mut objects = Vec::new();
    for (settings, expected) in rows.into_iter().chain([(last, 3)]) {
        fs::write(&config, settings).unwrap();
        let context = configured_context(root, &[]);
        let ws = crate::core::Workspace::new(&root.join("Wafer.toml"), &context).unwrap();
        let mut options = CompileOptions::new(&context, UserIntent::Build).unwrap();
        options.build_config.jobs = 1;
        let interner = UnitInterner::new();
        let bcx = create_sioxc_bcx(&ws, &options, &interner).unwrap();
        let built = BuildRunner::new(&bcx).unwrap().compile(&executor).unwrap();
        assert_eq!(recorded.invocations.lock().unwrap().len(), expected);
        objects.push(built.objects[0].path.clone());
    }
    assert!(objects.windows(2).all(|paths| paths[0] == paths[1]));
    assert_eq!(
        *recorded.inputs.lock().unwrap(),
        [Some("one".into()), Some("two".into()), Some("two".into())]
    );
}

#[cfg(unix)]
#[test]
#[ignore = "requires actual WAFER_TEST_SIOXC, WAFER_TEST_STD and GNU Make"]
fn native_aggregate_dependencies_are_literal_fresh_and_understood_by_actual_make() {
    use std::process::Command;
    let version = Command::new("make").arg("--version").output().unwrap();
    assert!(
        version.status.success()
            && String::from_utf8_lossy(&version.stdout).starts_with("GNU Make")
    );
    for (directory, relative) in [
        ("space #$(shell touch injected):semi;", false),
        ("wild[ab]*?project", false),
        ("wild[ab]*?back\\directory", false),
        ("percent%project", true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join(directory);
        fs::create_dir(&root).unwrap();
        drop(fixture(&root, &[]));
        let source = Path::new("rtl/literal \\; #cash$colon:pipe|semi;.siox");
        fs::rename(root.join("rtl/chip.siox"), root.join(source)).unwrap();
        fs::write(root.join("Wafer.toml"), format!("[package]\nname='device'\nversion='1.0.0'\nautolib=false\n[[bin]]\nname='chip'\npath={}\n", serde_json::to_string(source.to_str().unwrap()).unwrap())).unwrap();
        if relative {
            fs::create_dir_all(root.join(".wafer")).unwrap();
            fs::write(
                root.join(".wafer/config.toml"),
                format!(
                    "[build]\ndep-info-basedir={}\n",
                    serde_json::to_string(root.to_str().unwrap()).unwrap()
                ),
            )
            .unwrap();
        }
        let trap = dir.path().join("wildaZZproject/target/debug/chip.o");
        fs::create_dir_all(trap.parent().unwrap()).unwrap();
        fs::write(trap, "glob trap, not a compiled artifact").unwrap();
        let context = configured_context(&root, &[]);
        let ws = crate::core::Workspace::new(&root.join("Wafer.toml"), &context).unwrap();
        let mut options = CompileOptions::new(&context, UserIntent::Build).unwrap();
        options.build_config.jobs = 1;
        let interner = UnitInterner::new();
        let bcx = create_sioxc_bcx(&ws, &options, &interner).unwrap();
        let recorded = Arc::new(NativeExecutor::default());
        let executor: Arc<dyn Executor> = recorded.clone();
        BuildRunner::new(&bcx).unwrap().compile(&executor).unwrap();
        let depfile = root.join("target/debug/chip.d");
        let text = fs::read_to_string(&depfile).unwrap();
        assert!(text.contains("/std/"), "std sources missing from aggregate");
        let before = paths::mtime(&depfile).unwrap();
        BuildRunner::new(&bcx).unwrap().compile(&executor).unwrap();
        assert_eq!(recorded.invocations.lock().unwrap().len(), 1);
        assert_eq!(
            paths::mtime(&depfile).unwrap(),
            before,
            "unchanged dep-info was rewritten"
        );
        let outside = root.join("unrelated-data");
        fs::write(&outside, "preserve me").unwrap();
        fs::remove_file(&depfile).unwrap();
        std::os::unix::fs::symlink(&outside, &depfile).unwrap();
        BuildRunner::new(&bcx).unwrap().compile(&executor).unwrap();
        assert_eq!(recorded.invocations.lock().unwrap().len(), 1);
        assert_eq!(fs::read_to_string(&outside).unwrap(), "preserve me");
        assert!(!depfile.is_symlink() && depfile.is_file());
        let target = text.split_once(": ").unwrap().0;
        fs::write(root.join("harness.mk"), format!("{target}:\n\t@false\n")).unwrap();
        let object = if relative {
            Path::new("target/debug/chip.o").to_path_buf()
        } else {
            root.join("target/debug/chip.o")
        };
        let query = || {
            Command::new("make")
                .current_dir(&root)
                .args(["-r", "-f", "harness.mk", "-f"])
                .arg(&depfile)
                .arg("-q")
                .arg(&object)
                .output()
                .unwrap()
        };
        let fresh = query();
        assert!(
            fresh.status.success(),
            "{}{}",
            String::from_utf8_lossy(&fresh.stdout),
            String::from_utf8_lossy(&fresh.stderr)
        );
        assert!(
            !root.join("injected").exists(),
            "literal filename executed a Make expansion"
        );
        let compiled = paths::mtime(&root.join("target/debug/chip.o")).unwrap();
        filetime::set_file_mtime(
            root.join(source),
            filetime::FileTime::from_unix_time(compiled.unix_seconds() + 1, 0),
        )
        .unwrap();
        assert_eq!(
            query().status.code(),
            Some(1),
            "Make missed a changed native input"
        );
    }
}

#[test]
#[ignore = "requires actual WAFER_TEST_SIOXC and WAFER_TEST_STD"]
fn aggregate_native_dependencies_never_overwrite_an_explicit_source_in_the_output_slot() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    drop(fixture(root, &[]));
    let source = root.join("target/debug/chip.d");
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    let original = fs::read(root.join("rtl/chip.siox")).unwrap();
    fs::write(&source, &original).unwrap();
    fs::write(root.join("Wafer.toml"), "[package]\nname='device'\nversion='1.0.0'\nautolib=false\n[[bin]]\nname='chip'\npath='target/debug/chip.d'\n").unwrap();
    let context = configured_context(root, &[]);
    let ws = crate::core::Workspace::new(&root.join("Wafer.toml"), &context).unwrap();
    let mut options = CompileOptions::new(&context, UserIntent::Build).unwrap();
    options.build_config.jobs = 1;
    let interner = UnitInterner::new();
    let bcx = create_sioxc_bcx(&ws, &options, &interner).unwrap();
    let executor: Arc<dyn Executor> = Arc::new(NativeExecutor::default());
    let error = BuildRunner::new(&bcx)
        .unwrap()
        .compile(&executor)
        .err()
        .unwrap();
    assert!(
        error
            .to_string()
            .contains("would overwrite a source or artifact")
    );
    assert_eq!(fs::read(&source).unwrap(), original);
    // Simulate losing the internal sidecar between compilation and root finishing.
    let mut runner = BuildRunner::new(&bcx).unwrap();
    runner.prepare_units().unwrap();
    runner.prepare().unwrap();
    fs::remove_file(fingerprint::dep_info_loc(&mut runner, &bcx.roots[0])).unwrap();
    let error = output_depinfo(&mut runner, &bcx.roots[0]).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("cannot collect native dependency inputs")
    );
    assert_eq!(fs::read(source).unwrap(), original);
}

#[test]
#[ignore = "requires actual WAFER_TEST_SIOXC and WAFER_TEST_STD"]
fn public_workspace_compile_dispatches_native_work_and_reuses_fingerprints() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let context = fixture(root, &[]);
    let ws = crate::core::Workspace::new(&root.join("Wafer.toml"), &context).unwrap();
    let mut options = CompileOptions::new(&context, UserIntent::Build).unwrap();
    options.build_config.jobs = 1;
    let recorded = Arc::new(NativeExecutor::default());
    let executor: Arc<dyn Executor> = recorded.clone();
    let first = crate::ops::compile_with_exec(&ws, &options, &executor).unwrap();
    assert_eq!(first.objects.len(), 1);
    assert!(first.tests.is_empty() && first.binaries.is_empty());
    let path = &first.objects[0].path;
    assert!(fs::metadata(path).unwrap().len() > 0);
    let second = crate::ops::compile_with_exec(&ws, &options, &executor).unwrap();
    assert_eq!(second.objects[0].path, *path);
    assert_eq!(recorded.invocations.lock().unwrap().len(), 1);
    let built = crate::ops::compile(&ws, &options).unwrap();
    assert_eq!(built.objects[0].path, *path);
    assert!(root.join("target/debug/chip.d").is_file());
}

#[test]
#[ignore = "requires actual WAFER_TEST_SIOXC and WAFER_TEST_STD"]
fn public_workspace_test_pipeline_batches_filters_runs_and_preserves_native_failures() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut context = fixture(root, &[]);
    fs::write(
        root.join("Wafer.toml"),
        "[workspace]\nmembers=['batch','smoke']\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("batch/src")).unwrap();
    fs::create_dir_all(root.join("smoke/tests")).unwrap();
    fs::write(
        root.join("batch/Wafer.toml"),
        "[package]\nname='device'\nversion='1.0.0'\n[lib]\nname='chip'\n",
    )
    .unwrap();
    fs::write(root.join("smoke/Wafer.toml"), "[package]\nname='smoke'\nversion='1.0.0'\nautolib=false\n[[test]]\nname='smoke'\npath='tests/smoke.siox'\n").unwrap();
    fs::write(root.join("batch/src/lib.siox"), "module api; #[test] entity Pass {} impl Pass { process { assert!(2 + 2 == 4); } } #[test] entity Fail {} impl Fail { process { assert!(false); } }\n").unwrap();
    fs::write(
        root.join("smoke/tests/smoke.siox"),
        "module smoke; #[test] entity Smoke {} impl Smoke { process { assert!(false); } }\n",
    )
    .unwrap();
    context.set_env(
        [
            ("SIOXC".into(), tool("WAFER_TEST_SIOXC")),
            (
                "WAFER_ENCODED_SIOXCFLAGS".into(),
                format!("--std\u{1f}{}\u{1f}-Awarnings", tool("WAFER_TEST_STD")),
            ),
            ("RUSTC".into(), "must-not-run-rustc".into()),
            ("RUSTDOC".into(), "must-not-run-rustdoc".into()),
        ]
        .into(),
    );
    let ws = crate::core::Workspace::new(&root.join("Wafer.toml"), &context).unwrap();
    let mut options = CompileOptions::new(&context, UserIntent::Test).unwrap();
    options.spec = crate::ops::Packages::Default;
    options.build_config.jobs = 1;
    let recorded = Arc::new(NativeExecutor::default());
    let executor: Arc<dyn Executor> = recorded.clone();
    let built = crate::ops::compile_with_exec(&ws, &options, &executor).unwrap();
    assert_eq!(built.tests.len(), 2);
    assert!(built.objects.is_empty() && built.binaries.is_empty() && built.to_doc_test.is_empty());
    assert_eq!(recorded.invocations.lock().unwrap().len(), 2);
    let library = built
        .tests
        .iter()
        .find(|test| test.unit.target.is_lib())
        .unwrap();
    let list = built
        .target_process(&library.path, library.unit.kind, &library.unit.pkg, None)
        .unwrap()
        .arg("--list")
        .exec_with_output()
        .unwrap();
    let names = String::from_utf8(list.stdout).unwrap();
    let mut names = names.lines().collect::<Vec<_>>();
    names.sort();
    assert_eq!(names, ["api::Fail", "api::Pass"]);
    crate::ops::compile_with_exec(&ws, &options, &executor).unwrap();
    assert_eq!(recorded.invocations.lock().unwrap().len(), 2);
    let mut test_options = crate::ops::TestOptions {
        compile_opts: options,
        no_run: true,
        no_fail_fast: false,
    };
    let error = crate::ops::run_tests(&ws, &test_options, &["--nocapture"])
        .err()
        .unwrap();
    assert!(
        error
            .error
            .unwrap()
            .to_string()
            .contains("unsupported native test harness argument")
    );
    let vcd = root.join("public-api.vcd");
    let arguments = ["api::Pass", "-o", vcd.to_str().unwrap()];
    crate::ops::run_tests(&ws, &test_options, &arguments).unwrap();
    assert!(!vcd.exists(), "no-run executed a test");
    context
        .shell()
        .set_verbosity(crate::core::shell::Verbosity::Quiet);
    test_options.no_run = false;
    crate::ops::run_tests(&ws, &test_options, &arguments).unwrap();
    assert!(
        fs::read_to_string(&vcd)
            .unwrap()
            .contains("$enddefinitions $end")
    );
    let error = crate::ops::run_tests(&ws, &test_options, &["api::Fail"])
        .err()
        .unwrap();
    assert_eq!(error.exit_code, 1);
    test_options.no_fail_fast = true;
    let error = crate::ops::run_tests(&ws, &test_options, &[])
        .err()
        .unwrap();
    assert_eq!(error.exit_code, 101);
    assert!(
        error
            .error
            .unwrap()
            .to_string()
            .contains("2 targets failed")
    );
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires actual WAFER_TEST_SIOXC, WAFER_TEST_STD and its native linker driver"]
fn native_test_freshness_tracks_reported_tools_config_and_library_bytes() {
    use std::io::{Seek, SeekFrom, Write};
    use std::process::Command;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut context = fixture(root, &[]);
    fs::write(
        root.join("Wafer.toml"),
        "[package]\nname='device'\nversion='1.0.0'\n[lib]\nname='chip'\npath='rtl/chip.siox'\n",
    )
    .unwrap();
    fs::write(
        root.join("rtl/chip.siox"),
        "module chip; #[test] entity Smoke {} impl Smoke { process { assert!(1 + 1 == 2); } }\n",
    )
    .unwrap();
    let query = Command::new(tool("WAFER_TEST_SIOXC"))
        .arg("--print=linker")
        .output()
        .unwrap();
    assert!(query.status.success(), "{query:?}");
    let actual = String::from_utf8(query.stdout).unwrap();
    let selected_child = Command::new(actual.trim_end())
        .arg("-print-prog-name=ld")
        .output()
        .unwrap();
    assert!(selected_child.status.success());
    let selected_child = String::from_utf8(selected_child.stdout).unwrap();
    let selected_library = Command::new(actual.trim_end())
        .arg("-print-file-name=libz.so")
        .output()
        .unwrap();
    assert!(selected_library.status.success());
    let selected_library = String::from_utf8(selected_library.stdout).unwrap();
    let library_dir = root.join("library space #cash$");
    fs::create_dir(&library_dir).unwrap();
    let library = library_dir.join("libz.so");
    fs::copy(selected_library.trim_end(), &library).unwrap();
    fs::OpenOptions::new()
        .append(true)
        .open(&library)
        .unwrap()
        .write_all(b"wafer-library-a")
        .unwrap();
    let library_metadata = fs::metadata(&library).unwrap();
    fs::create_dir(root.join("tools")).unwrap();
    let child = root.join("tools/ld");
    fs::copy(selected_child.trim_end(), &child).unwrap();
    fs::OpenOptions::new()
        .append(true)
        .open(&child)
        .unwrap()
        .write_all(b"wafer-child-a")
        .unwrap();
    let child_metadata = fs::metadata(&child).unwrap();
    let driver = root.join("tools/clang");
    fs::copy(actual.trim_end(), &driver).unwrap();
    // ELF permits a trailing marker; both revisions remain the real driver.
    fs::OpenOptions::new()
        .append(true)
        .open(&driver)
        .unwrap()
        .write_all(b"wafer-linker-a")
        .unwrap();
    let metadata = fs::metadata(&driver).unwrap();
    // Real Clang default configuration selects the copied library before system paths.
    let configuration = root.join("tools/clang.cfg");
    fs::write(
        &configuration,
        format!("-L{:?}\n# wafer-config-a", library_dir),
    )
    .unwrap();
    let configuration_metadata = fs::metadata(&configuration).unwrap();
    let version = Command::new(&driver).arg("--version").output().unwrap();
    assert!(version.status.success());
    let path = std::env::join_paths(
        std::iter::once(root.join("tools")).chain(std::env::split_paths(&tool("PATH"))),
    )
    .unwrap()
    .into_string()
    .unwrap();
    fs::create_dir(root.join(".wafer")).unwrap();
    fs::write(
        root.join(".wafer/config.toml"),
        format!(
            "[env]\nPATH={{value={},force=true}}\n",
            toml::Value::String(path)
        ),
    )
    .unwrap();
    context.set_env(
        [
            ("SIOXC".into(), tool("WAFER_TEST_SIOXC")),
            (
                "WAFER_ENCODED_SIOXCFLAGS".into(),
                format!("--std\u{1f}{}\u{1f}-Awarnings", tool("WAFER_TEST_STD")),
            ),
            ("RUSTC".into(), "must-not-run-rustc".into()),
        ]
        .into(),
    );
    let ws = crate::core::Workspace::new(&root.join("Wafer.toml"), &context).unwrap();
    let mut options = CompileOptions::new(&context, UserIntent::Test).unwrap();
    options.build_config.jobs = 1;
    let recorded = Arc::new(NativeExecutor::default());
    let executor: Arc<dyn Executor> = recorded.clone();
    let mut output = None;
    for (index, expected) in [1, 1, 2, 2, 3, 3, 4, 4, 5, 5].into_iter().enumerate() {
        if index > 0 && index % 2 == 0 {
            let (file_path, metadata) = match index {
                2 => (&driver, &metadata),
                4 => (&library, &library_metadata),
                6 => (&child, &child_metadata),
                8 => (&configuration, &configuration_metadata),
                _ => unreachable!(),
            };
            let mut file = fs::OpenOptions::new().write(true).open(file_path).unwrap();
            file.seek(SeekFrom::End(-1)).unwrap();
            file.write_all(b"b").unwrap();
            drop(file);
            filetime::set_file_mtime(
                file_path,
                filetime::FileTime::from_last_modification_time(&metadata),
            )
            .unwrap();
            let changed = fs::metadata(file_path).unwrap();
            assert_eq!(changed.len(), metadata.len());
            assert_eq!(changed.modified().unwrap(), metadata.modified().unwrap());
            let changed = Command::new(&driver).arg("--version").output().unwrap();
            assert!(changed.status.success());
            assert_eq!(changed.stdout, version.stdout);
        }
        let built = crate::ops::compile_with_exec(&ws, &options, &executor).unwrap();
        assert_eq!(recorded.invocations.lock().unwrap().len(), expected);
        let test = &built.tests[0];
        let inputs = fingerprint::parse_sioxc_dep_info(&test.path.with_extension("d")).unwrap();
        assert!(
            inputs.files[&library].is_some(),
            "the real linker must select the copied library"
        );
        assert!(
            inputs.files[&child].is_some(),
            "the actual child linker must be tracked"
        );
        assert!(
            inputs.files[&configuration].is_some(),
            "the loaded driver config must be tracked"
        );
        if let Some(previous) = output.replace(test.path.clone()) {
            assert_eq!(
                previous, test.path,
                "driver changes invalidate the existing cache slot"
            );
        }
        built
            .target_process(&test.path, test.unit.kind, &test.unit.pkg, None)
            .unwrap()
            .arg("-o")
            .arg(root.join("smoke.vcd"))
            .exec()
            .unwrap();
        assert!(
            fs::read_to_string(root.join("smoke.vcd"))
                .unwrap()
                .contains("$enddefinitions $end")
        );
    }
}

#[test]
#[ignore = "requires actual WAFER_TEST_SIOXC and WAFER_TEST_STD"]
fn public_workspace_compile_rejects_unmapped_native_warning_policy_before_layouts() {
    for policy in ["deny", "allow"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut context = fixture(root, &[]);
        context.nightly_features_allowed = true;
        context
            .configure(
                0,
                false,
                None,
                false,
                false,
                false,
                &None,
                &["warnings".into()],
                &[format!("build.warnings={policy:?}")],
            )
            .unwrap();
        let ws = crate::core::Workspace::new(&root.join("Wafer.toml"), &context).unwrap();
        let options = CompileOptions::new(&context, UserIntent::Build).unwrap();
        let error = crate::ops::compile(&ws, &options).err().unwrap();
        assert!(error.to_string().contains("build.warnings"));
        assert!(!root.join("target/debug").exists());
    }
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires actual WAFER_TEST_SIOXC, WAFER_TEST_STD and ELF readelf"]
fn inherited_native_link_environment_invalidates_cache_with_effective_override_precedence() {
    use std::process::Command;
    // Re-enter this test in isolated processes; never mutate the shared test environment.
    #[allow(clippy::disallowed_methods)]
    let child_root = std::env::var_os("__WAFER_NATIVE_ENV_TEST_ROOT");
    if let Some(root) = child_root {
        let root = std::path::PathBuf::from(root);
        let mut context = GlobalContext::new_wafer(Shell::new(), root.clone(), root.join("home"));
        context.set_search_stop_path(&root);
        context.set_env(
            [
                ("SIOXC".into(), tool("WAFER_TEST_SIOXC")),
                (
                    "WAFER_ENCODED_SIOXCFLAGS".into(),
                    format!("--std\u{1f}{}\u{1f}-Awarnings", tool("WAFER_TEST_STD")),
                ),
                ("RUSTC".into(), "must-not-run-rustc".into()),
            ]
            .into(),
        );
        let ws = crate::core::Workspace::new(&root.join("Wafer.toml"), &context).unwrap();
        let mut options = CompileOptions::new(&context, UserIntent::Test).unwrap();
        options.build_config.jobs = 1;
        let recorded = Arc::new(NativeExecutor::default());
        let executor: Arc<dyn Executor> = recorded.clone();
        let built = crate::ops::compile_with_exec(&ws, &options, &executor).unwrap();
        let test = &built.tests[0];
        built
            .target_process(&test.path, test.unit.kind, &test.unit.pkg, None)
            .unwrap()
            .arg("-o")
            .arg(root.join("environment.vcd"))
            .exec()
            .unwrap();
        assert!(
            fs::read_to_string(root.join("environment.vcd"))
                .unwrap()
                .contains("$enddefinitions $end")
        );
        fs::write(
            root.join("result.json"),
            serde_json::to_vec(&(recorded.invocations.lock().unwrap().len(), &test.path)).unwrap(),
        )
        .unwrap();
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir(root.join(".wafer")).unwrap();
    fs::write(
        root.join("Wafer.toml"),
        "[package]\nname='device'\nversion='1.0.0'\n[lib]\nname='chip'\n",
    )
    .unwrap();
    fs::write(
        root.join("src/lib.siox"),
        "module chip; #[test] entity Smoke {} impl Smoke { process { assert!(1 + 1 == 2); } }\n",
    )
    .unwrap();
    let test_name = concat!(
        module_path!(),
        "::inherited_native_link_environment_invalidates_cache_with_effective_override_precedence"
    )
    .split_once("::")
    .unwrap()
    .1;
    let rows = [
        (None, None, 1, None),
        (None, None, 0, None),
        (Some(""), None, 1, None),
        (Some(""), None, 0, None),
        (
            Some("/wafer-inherited-one"),
            None,
            1,
            Some("/wafer-inherited-one"),
        ),
        (
            Some("/wafer-inherited-one"),
            None,
            0,
            Some("/wafer-inherited-one"),
        ),
        (
            Some("/wafer-inherited-one"),
            Some("/wafer-forced"),
            1,
            Some("/wafer-forced"),
        ),
        (
            Some("/wafer-inherited-two"),
            Some("/wafer-forced"),
            0,
            Some("/wafer-forced"),
        ),
        (None, Some("/wafer-forced"), 0, Some("/wafer-forced")),
        (None, None, 1, None),
    ];
    let mut artifact = None;
    for (inherited, forced, expected, runpath) in rows {
        let config = forced
            .map(|value| format!("[env]\nLD_RUN_PATH={{value={value:?},force=true}}\n"))
            .unwrap_or_default();
        fs::write(root.join(".wafer/config.toml"), config).unwrap();
        let result = root.join("result.json");
        if result.exists() {
            fs::remove_file(&result).unwrap();
        }
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", test_name, "--ignored", "--nocapture"])
            .env("__WAFER_NATIVE_ENV_TEST_ROOT", root);
        match inherited {
            Some(value) => {
                command.env("LD_RUN_PATH", value);
            }
            None => {
                command.env_remove("LD_RUN_PATH");
            }
        }
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{inherited:?}/{forced:?}: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let (count, path): (usize, std::path::PathBuf) =
            serde_json::from_slice(&fs::read(result).unwrap()).unwrap();
        assert_eq!(count, expected, "{inherited:?}/{forced:?}");
        if let Some(previous) = artifact.replace(path.clone()) {
            assert_eq!(previous, path);
        }
        let headers = Command::new("readelf")
            .arg("-d")
            .arg(&path)
            .output()
            .unwrap();
        assert!(headers.status.success());
        let headers = String::from_utf8(headers.stdout).unwrap();
        if let Some(value) = runpath {
            assert!(
                headers.contains(value),
                "actual ELF runpath was not configured: {headers}"
            );
        } else {
            assert!(!headers.contains("/wafer-inherited") && !headers.contains("/wafer-forced"));
        }
    }
}
