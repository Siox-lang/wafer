//! Exercise the actual fork executables; no fake compiler or resolver.

use std::{
    path::{Path, PathBuf},
    process::{Command, Output},
};

fn write(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn command(binary: &str, root: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(binary);
    command
        .current_dir(root)
        .env_clear()
        .env("HOME", root.join("home"))
        .env("CARGO_HOME", root.join("home/.cargo"))
        .env("RUSTC", "compiler-must-not-be-executed")
        .env("RUSTUP_HOME", root.join("missing-rustup"))
        .args(args);
    command
}

fn cli(binary: &str, root: &Path, args: &[&str]) -> Output {
    command(binary, root, args).output().unwrap()
}

fn success(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

const WAFER: &str = env!("CARGO_BIN_EXE_wafer");
const CARGO: &str = env!("CARGO_BIN_EXE_cargo");

#[cfg(unix)]
fn plugin(root: &Path, path: &str, label: &str) {
    use std::os::unix::fs::PermissionsExt;
    write(
        root,
        path,
        &format!(
            r#"#!/bin/sh
printf '%s\n' '{label}' "${{WAFER-<unset>}}" "${{CARGO-<unset>}}" "$PWD"
printf 'arg=<%s>\n' "$@"
if [ "${{2-}}" = '--fail' ]; then exit 23; fi
if [ "${{2-}}" = '--jobserver' ]; then
    case " ${{CARGO_MAKEFLAGS-}} " in
        *' --jobserver-auth='*) auth=${{CARGO_MAKEFLAGS##*--jobserver-auth=}}; auth=${{auth%% *}} ;;
        *) exit 41 ;;
    esac
    case "$auth" in
        fifo:*) [ -p "${{auth#fifo:}}" ] || exit 42 ;;
        *,*) readfd=${{auth%,*}}; writefd=${{auth#*,}};
             [ -e "/proc/$$/fd/$readfd" ] && [ -e "/proc/$$/fd/$writefd" ] || exit 43 ;;
        *) exit 44 ;;
    esac
fi
"#
        ),
    );
    std::fs::set_permissions(root.join(path), std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
#[test]
fn external_commands_keep_tool_prefix_home_path_precedence_environment_and_exit_status() {
    use std::os::unix::ffi::OsStringExt;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for (binary, prefix, home, other_env) in [
        (WAFER, "wafer", "home/.wafer", "CARGO"),
        (CARGO, "cargo", "home/.cargo", "WAFER"),
    ] {
        for (directory, label) in [(format!("{home}/bin"), "home"), ("tools".into(), "path")] {
            plugin(root, &format!("{directory}/{prefix}-probe"), label);
        }
        let home_bin = root.join(home).join("bin");
        let path_bin = root.join("tools");
        for (path, label) in [
            (std::env::join_paths([&path_bin]).unwrap(), "home"),
            (
                std::env::join_paths([&path_bin, &home_bin]).unwrap(),
                "path",
            ),
            (
                std::env::join_paths([&home_bin, &path_bin]).unwrap(),
                "home",
            ),
        ] {
            let output = command(binary, root, &["probe", "space value", "--literal=$x;#"])
                .env("PATH", &path)
                .env(other_env, "unrelated-tool-value")
                .output()
                .unwrap();
            let text = success(output);
            let lines: Vec<_> = text.lines().collect();
            assert_eq!(lines[0], label);
            let (own, other) = if prefix == "wafer" {
                (lines[1], lines[2])
            } else {
                (lines[2], lines[1])
            };
            assert_eq!(Path::new(own), Path::new(binary));
            assert_eq!(other, "unrelated-tool-value");
            assert_eq!(Path::new(lines[3]), root);
            assert_eq!(
                &lines[4..],
                ["arg=<probe>", "arg=<space value>", "arg=<--literal=$x;#>"]
            );
            if prefix == "wafer" {
                let listing = success(
                    command(binary, root, &["--list", "-v"])
                        .env("PATH", &path)
                        .output()
                        .unwrap(),
                );
                let probe = listing
                    .lines()
                    .find(|line| line.trim_start().starts_with("probe "))
                    .unwrap();
                assert!(
                    probe.contains(
                        root.join(if label == "home" {
                            format!("{home}/bin/{prefix}-probe")
                        } else {
                            format!("tools/{prefix}-probe")
                        })
                        .to_str()
                        .unwrap()
                    ),
                    "{probe}"
                );
            }
        }
        let failed = command(binary, root, &["probe", "--fail"])
            .env("PATH", &path_bin)
            .output()
            .unwrap();
        assert_eq!(failed.status.code(), Some(23));
        let raw = command(binary, root, &["probe"])
            .arg(std::ffi::OsString::from_vec(b"value\xff".to_vec()))
            .output()
            .unwrap();
        assert!(raw.status.success());
        assert!(raw.stdout.ends_with(b"arg=<value\xff>\n"));
        write(
            root,
            &format!("{home}/bin/{prefix}-probe"),
            "#!/bin/sh\nexit 23\n",
        );
        assert_eq!(
            command(binary, root, &["help", "probe"])
                .output()
                .unwrap()
                .status
                .code(),
            Some(23)
        );
    }
    plugin(root, "custom home/bin/wafer-probe", "custom-home");
    let text = success(
        command(WAFER, root, &["probe"])
            .env("PATH", root.join("tools"))
            .env("WAFER_HOME", root.join("custom home"))
            .output()
            .unwrap(),
    );
    assert!(text.starts_with("custom-home\n"));
}

#[cfg(unix)]
#[test]
fn wafer_plugin_alias_help_and_listing_do_not_unlock_unsupported_builtins() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    plugin(root, "tools/wafer-probe", "wafer-probe");
    plugin(root, "tools/cargo-rust-only", "must-not-run");
    plugin(root, "tools/wafer-publish", "must-not-run");
    plugin(root, "tools/wafer-c", "must-not-run");
    plugin(root, "tools/wafer-anything.rs", "must-not-run");
    write(
        root,
        ".wafer/config.toml",
        "[alias]\nquick=['probe', 'fixed value']\nhelp-probe='probe'\nblocked='bench'\n",
    );
    let run = |args: &[&str]| {
        command(WAFER, root, args)
            .env("PATH", root.join("tools"))
            .output()
            .unwrap()
    };
    let alias = success(run(&["quick", "tail"]));
    assert!(alias.contains("arg=<probe>\narg=<fixed value>\narg=<tail>\n"));
    for args in [
        ["help", "probe"],
        ["help", "help-probe"],
        ["probe", "--help"],
    ] {
        let help = success(run(&args));
        assert!(help.contains("arg=<probe>\narg=<--help>\n"), "{help}");
    }
    let builtin_help = success(run(&["help", "metadata"]));
    assert!(builtin_help.contains("Usage:") && builtin_help.contains("metadata"));
    assert!(success(run(&["help", "quick"])).contains("is aliased to"));
    let list = success(run(&["--list"]));
    assert!(list.contains("probe") && list.contains("quick"));
    assert!(!list.contains("rust-only"));
    assert!(!list.contains("anything.rs"));
    assert!(
        !list
            .lines()
            .any(|line| matches!(line.split_whitespace().next(), Some("bench" | "r")))
    );
    for args in [
        vec!["bench"],
        vec!["blocked"],
        vec!["help", "bench"],
        vec!["r"],
        vec!["anything.rs"],
    ] {
        let output = run(&args);
        assert!(!output.status.success(), "{args:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("adapter is not implemented"),
            "{args:?}: {output:?}"
        );
        assert!(!String::from_utf8_lossy(&output.stdout).contains("must-not-run"));
    }
    assert!(!root.join("target").exists() && !root.join("Wafer.lock").exists());
}

#[cfg(unix)]
#[test]
fn wafer_external_lookup_rejects_wrong_prefix_and_nonexecutables_without_rust_hints() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    plugin(root, "tools/cargo-rust-only", "must-not-run");
    write(root, "tools/wafer-noexec", "not executable");
    for name in ["rust-only", "noexec", "missing", "+nightly"] {
        let output = command(WAFER, root, &[name])
            .env("PATH", root.join("tools"))
            .output()
            .unwrap();
        assert!(!output.status.success());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(
            error.contains("no such command") && error.contains("wafer --list"),
            "{error}"
        );
        assert!(
            !error.contains("cargo search") && !error.contains("rustup"),
            "{error}"
        );
        assert!(!String::from_utf8_lossy(&output.stdout).contains("must-not-run"));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn external_commands_inherit_live_jobserver_handles_for_both_tools() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let client = jobserver::Client::new(2).unwrap();
    for (binary, prefix, home) in [
        (WAFER, "wafer", "home/.wafer"),
        (CARGO, "cargo", "home/.cargo"),
    ] {
        plugin(root, &format!("{home}/bin/{prefix}-probe"), "jobserver");
        let mut cmd = command(binary, root, &["probe", "--jobserver"]);
        client.configure(&mut cmd);
        assert!(success(cmd.output().unwrap()).starts_with("jobserver\n"));
    }
}

#[test]
fn cargo_reference_keeps_embedded_help_without_a_book_or_man_viewer() {
    let dir = tempfile::tempdir().unwrap();
    let manuals = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/doc/man/generated_txt");
    let mut checked = 0;
    for entry in std::fs::read_dir(manuals).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|value| value.to_str()) != Some("txt") {
            continue;
        }
        let stem = path.file_stem().unwrap().to_str().unwrap();
        let Some(subcommand) = stem.strip_prefix("cargo-") else {
            continue;
        };
        let output = command(CARGO, dir.path(), &["help", subcommand])
            .env("PATH", "")
            .output()
            .unwrap();
        assert!(output.stderr.is_empty(), "{subcommand}: {output:?}");
        assert_eq!(
            success(output),
            std::fs::read_to_string(&path).unwrap(),
            "{subcommand}"
        );
        checked += 1;
    }
    assert!(checked > 0, "reference manuals must not silently disappear");
}

#[test]
fn dependency_tree_help_and_version_need_neither_a_manifest_nor_a_compiler() {
    let dir = tempfile::tempdir().unwrap();
    for (binary, prefix) in [(WAFER, "wafer"), (CARGO, "cargo")] {
        let version = success(cli(binary, dir.path(), &["tree", "-V"]));
        assert!(version.starts_with(&format!("{prefix} ")), "{version}");
        let help = success(cli(binary, dir.path(), &["tree", "--help"]));
        assert!(help.contains(&format!("{prefix} help tree")), "{help}");
        let help = success(
            command(binary, dir.path(), &["help", "tree"])
                .env("PATH", "")
                .output()
                .unwrap(),
        );
        assert!(
            help.contains("dependency graph") || help.contains("dependency tree"),
            "{help}"
        );
        assert!(!dir.path().join("Wafer.lock").exists());
        assert!(!dir.path().join("Cargo.lock").exists());
    }
}

fn metadata(binary: &str, root: &Path) -> serde_json::Value {
    serde_json::from_str(&success(cli(
        binary,
        root,
        &["metadata", "--no-deps", "--format-version", "1"],
    )))
    .unwrap()
}

#[test]
fn wafer_bootstrap_brands_and_rejects_unadapted_operations_before_side_effects() {
    let dir = tempfile::tempdir().unwrap();
    assert!(success(cli(WAFER, dir.path(), &["--version"])).starts_with("wafer "));
    assert!(success(cli(CARGO, dir.path(), &["--version"])).starts_with("cargo "));
    assert!(success(cli(WAFER, dir.path(), &["version"])).starts_with("wafer "));
    let help = success(cli(WAFER, dir.path(), &["--help"]));
    assert!(help.contains("Cargo-based Siox") && help.contains("metadata --no-deps"));
    assert!(!help.contains("Rust's package manager"));
    let list = success(cli(WAFER, dir.path(), &["--list"]));
    assert!(
        list.contains("locate-project")
            && list.contains("publish")
            && !list
                .lines()
                .any(|line| line.split_whitespace().next() == Some("bench"))
    );
    for args in [
        vec!["update", "--breaking"],
        vec!["run"],
        vec!["doc"],
        vec!["install", "--path", "not-created"],
    ] {
        let output = cli(WAFER, dir.path(), &args);
        assert!(!output.status.success(), "{args:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("adapter is not implemented"),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    // Registry commands work, but only against a registry the user names.
    let output = cli(WAFER, dir.path(), &["search", "siox"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Wafer has no public registry"));
    assert!(!dir.path().join("target").exists());
    assert!(!dir.path().join("not-created").exists());
    assert!(!dir.path().join("Wafer.lock").exists());
}

#[test]
fn cargo_and_wafer_locate_their_own_manifests_without_fallback() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "Cargo.toml",
        "[package]\nname='rust_reference'\n",
    );
    write(
        dir.path(),
        "src/lib.rs",
        "not valid Rust; metadata must not compile",
    );
    write(dir.path(), "Wafer.toml", "[package]\nname='siox_project'\n");
    std::fs::create_dir_all(dir.path().join("nested/deep")).unwrap();
    for (binary, filename) in [(CARGO, "Cargo.toml"), (WAFER, "Wafer.toml")] {
        let output = success(cli(
            binary,
            &dir.path().join("nested/deep"),
            &["locate-project", "--message-format", "plain"],
        ));
        assert_eq!(PathBuf::from(output.trim()), dir.path().join(filename));
    }
    let wrong = cli(
        WAFER,
        dir.path(),
        &["locate-project", "--manifest-path", "Cargo.toml"],
    );
    let rust_metadata = success(cli(
        CARGO,
        dir.path(),
        &["metadata", "--no-deps", "--format-version", "1"],
    ));
    let rust_metadata: serde_json::Value = serde_json::from_str(&rust_metadata).unwrap();
    assert_eq!(
        rust_metadata["packages"][0]["targets"][0]["name"],
        "rust_reference"
    );
    assert!(!wrong.status.success());
    assert!(String::from_utf8_lossy(&wrong.stderr).contains("Wafer.toml"));
    std::fs::remove_file(dir.path().join("Wafer.toml")).unwrap();
    let missing = cli(WAFER, dir.path(), &["locate-project"]);
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("could not find `Wafer.toml`"));
}

#[test]
fn wafer_metadata_reuses_cargo_with_real_library_names_and_explicit_siox_paths() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "Wafer.toml",
        "[package]\nname='controller'\nversion='0.1.0'\n[lib]\nname='vendor'\npath='src/lib.siox'\n[[test]]\nname='smoke'\npath='tests/smoke.siox'\n",
    );
    write(
        dir.path(),
        "src/lib.siox",
        "not valid Siox; metadata must not analyze it",
    );
    write(dir.path(), "tests/smoke.siox", "also not valid Siox");
    let output = success(cli(
        WAFER,
        dir.path(),
        &["metadata", "--no-deps", "--format-version", "1"],
    ));
    let json: serde_json::Value = serde_json::from_str(&output).unwrap();
    assert!(json["resolve"].is_null());
    assert_eq!(json["packages"][0]["name"], "controller");
    assert!(json["packages"][0].get("edition").is_none());
    assert!(json["packages"][0].get("rust_version").is_none());
    let targets = json["packages"][0]["targets"].as_array().unwrap();
    assert!(targets.iter().any(|target| target["name"] == "vendor"
        && target["src_path"] == dir.path().join("src/lib.siox").to_str().unwrap()));
    assert!(targets.iter().any(|target| target["name"] == "smoke"));
    assert!(
        targets
            .iter()
            .all(|target| target.get("edition").is_none() && target.get("crate_types").is_none())
    );
    assert!(!output.contains("vendor::lib"));
    assert!(!dir.path().join("target").exists());
    assert!(!dir.path().join("Wafer.lock").exists());
    write(
        dir.path(),
        "Wafer.toml",
        "[package]\nname='controller'\n[modules]\nvendor='src/lib.siox'\n",
    );
    let output = cli(
        WAFER,
        dir.path(),
        &["metadata", "--no-deps", "--format-version", "1"],
    );
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("does not support a [modules] table"));
}

#[test]
fn wafer_workspaces_and_inherited_package_metadata_use_wafer_manifests() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "Wafer.toml",
        "[workspace]\nmembers=['dies/*']\n[workspace.package]\nversion='1.2.3'\nlicense='MIT'\n",
    );
    write(
        dir.path(),
        "dies/controller/Wafer.toml",
        "[package]\nname='controller'\nversion.workspace=true\nlicense.workspace=true\nworkspace='../..'\n[lib]\nname='vendor'\npath='src/lib.siox'\n",
    );
    write(
        dir.path(),
        "dies/controller/src/lib.siox",
        "not valid Siox; workspace discovery is compiler independent",
    );
    let output = success(cli(
        WAFER,
        dir.path(),
        &["metadata", "--no-deps", "--format-version", "1"],
    ));
    let json: serde_json::Value = serde_json::from_str(&output).unwrap();
    assert_eq!(json["packages"].as_array().unwrap().len(), 1);
    assert_eq!(json["packages"][0]["version"], "1.2.3");
    assert_eq!(json["packages"][0]["license"], "MIT");
    let location = success(cli(
        WAFER,
        &dir.path().join("dies/controller"),
        &["locate-project", "--workspace", "--message-format", "plain"],
    ));
    assert_eq!(
        PathBuf::from(location.trim()),
        dir.path().join("Wafer.toml")
    );
}

#[test]
fn target_discovery_uses_each_languages_extension_and_preserves_cargo_layout() {
    let dir = tempfile::tempdir().unwrap();
    for manifest in ["Cargo.toml", "Wafer.toml"] {
        write(
            dir.path(),
            manifest,
            "[package]\nname='controller'\n[lib]\nname='vendor'\n",
        );
    }
    let sources = [
        ("lib", "vendor", "src/lib"),
        ("bin", "controller", "src/main"),
        ("bin", "tool", "src/bin/tool"),
        ("bin", "nested_tool", "src/bin/nested_tool/main"),
        ("example", "demo", "examples/demo"),
        ("example", "nested_demo", "examples/nested_demo/main"),
        ("test", "smoke", "tests/smoke"),
        ("test", "nested_smoke", "tests/nested_smoke/main"),
        ("bench", "perf", "benches/perf"),
        ("bench", "nested_perf", "benches/nested_perf/main"),
    ];
    for ext in ["rs", "siox"] {
        for (_, _, path) in sources {
            write(
                dir.path(),
                &format!("{path}.{ext}"),
                "metadata must not compile this",
            );
        }
        for path in [
            "tests/.hidden",
            "tests/support/helper",
            "tests/rust_only/main",
        ] {
            if path != "tests/rust_only/main" || ext == "rs" {
                write(
                    dir.path(),
                    &format!("{path}.{ext}"),
                    "not an inferred Siox test",
                );
            }
        }
    }
    write(dir.path(), "build.rs", "not a Siox build script");

    for (binary, ext) in [(CARGO, "rs"), (WAFER, "siox")] {
        let json = metadata(binary, dir.path());
        let targets = json["packages"][0]["targets"].as_array().unwrap();
        for (kind, name, path) in sources {
            assert!(
                targets.iter().any(|target| {
                    target["name"] == name
                        && target["kind"] == serde_json::json!([kind])
                        && target["src_path"]
                            == dir.path().join(format!("{path}.{ext}")).to_str().unwrap()
                }),
                "{binary}: {kind} {name}: {targets:?}"
            );
        }
        assert_eq!(
            targets.len(),
            sources.len() + if ext == "rs" { 2 } else { 0 }
        );
        if binary == WAFER {
            assert!(
                targets
                    .iter()
                    .all(|target| target["src_path"].as_str().unwrap().ends_with(".siox"))
            );
        }
    }
}

#[test]
fn wafer_discovery_merges_explicit_targets_and_honors_auto_discovery_switches() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "Wafer.toml",
        "[package]\nname='controller'\nbuild=false\n[lib]\nname='vendor'\n[[test]]\nname='named'\npath='checks/custom.siox'\n",
    );
    for path in [
        "src/lib.siox",
        "src/main.siox",
        "tests/smoke.siox",
        "checks/custom.siox",
        "examples/demo.siox",
        "benches/perf.siox",
    ] {
        write(dir.path(), path, "metadata only");
    }
    let json = metadata(WAFER, dir.path());
    let targets = json["packages"][0]["targets"].as_array().unwrap();
    assert_eq!(targets.len(), 6);
    assert!(targets.iter().any(|target| target["name"] == "smoke"));
    assert!(targets.iter().any(|target| target["name"] == "named"));

    write(
        dir.path(),
        "Wafer.toml",
        "[package]\nname='controller'\nautolib=false\nautobins=false\nautotests=false\nautoexamples=false\nautobenches=false\n[lib]\nname='vendor'\npath='src/lib.siox'\n[[test]]\nname='named'\npath='checks/custom.siox'\n",
    );
    let json = metadata(WAFER, dir.path());
    let targets = json["packages"][0]["targets"].as_array().unwrap();
    assert_eq!(targets.len(), 2);
    assert!(
        targets
            .iter()
            .all(|target| target["name"] == "vendor" || target["name"] == "named")
    );
}

#[test]
fn wafer_discovery_diagnostics_use_siox_and_never_take_rust_legacy_fallbacks() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "src/lib.rs", "not a Siox source");
    write(dir.path(), "src/vendor.rs", "not a Siox legacy library");
    for (manifest, message) in [
        ("[package]\nname='controller'\n", "src/lib.siox"),
        (
            "[package]\nname='controller'\n[lib]\nname='vendor'\n",
            "can't find library `vendor`",
        ),
        (
            "[package]\nname='controller'\n[[bin]]\nname='missing'\n",
            "src/bin/missing.siox",
        ),
    ] {
        write(dir.path(), "Wafer.toml", manifest);
        let output = cli(
            WAFER,
            dir.path(),
            &["metadata", "--no-deps", "--format-version", "1"],
        );
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success());
        assert!(error.contains(message), "{error}");
        assert!(
            !error.contains("src/lib.rs") && !error.contains("missing.rs"),
            "{error}"
        );
    }
    write(dir.path(), "src/lib.siox", "metadata only");
    write(dir.path(), "test/smoke.siox", "wrong directory");
    write(
        dir.path(),
        "Wafer.toml",
        "[package]\nname='controller'\n[[test]]\nname='smoke'\n",
    );
    write(
        dir.path(),
        "Cargo.toml",
        "[package]\nname='controller'\n[[test]]\nname='smoke'\n",
    );
    write(dir.path(), "test/smoke.rs", "wrong directory");
    // Cargo metadata defers invalid test-target errors and keeps usable targets.
    for binary in [WAFER, CARGO] {
        let json = metadata(binary, dir.path());
        let targets = json["packages"][0]["targets"].as_array().unwrap();
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0]["kind"], serde_json::json!(["lib"]));
    }

    write(dir.path(), "tests/smoke.siox", "first candidate");
    write(dir.path(), "tests/smoke/main.siox", "second candidate");
    write(dir.path(), "tests/smoke.rs", "first candidate");
    write(dir.path(), "tests/smoke/main.rs", "second candidate");
    for binary in [WAFER, CARGO] {
        let json = metadata(binary, dir.path());
        assert_eq!(json["packages"][0]["targets"].as_array().unwrap().len(), 1);
    }
}

#[test]
fn wafer_explicit_build_scripts_fail_until_their_adapter_exists() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "src/lib.siox", "metadata only");
    for setting in ["build=true", "build='build.siox'", "metabuild=['generate']"] {
        write(
            dir.path(),
            "Wafer.toml",
            &format!("[package]\nname='controller'\n{setting}\n"),
        );
        let output = cli(
            WAFER,
            dir.path(),
            &["metadata", "--no-deps", "--format-version", "1"],
        );
        assert!(!output.status.success());
        assert!(
            String::from_utf8_lossy(&output.stderr)
                .contains("build-script adapter is not implemented"),
            "{setting}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn wafer_home_and_project_config_are_isolated_from_cargo() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "Wafer.toml", "[package]\nname='controller'\n");
    write(root, "Cargo.toml", "[package]\nname='controller'\n");
    write(root, "src/lib.siox", "metadata only");
    write(root, "src/lib.rs", "metadata only");
    write(root, ".cargo/config.toml", "[broken Cargo config");
    write(root, "home/.cargo/config.toml", "[broken Cargo home config");
    write(
        root,
        "home/.wafer/config.toml",
        "[build]\ntarget-dir='default-output'\n",
    );
    assert_eq!(
        metadata(WAFER, root)["target_directory"],
        root.join("home/default-output").to_str().unwrap()
    );
    let cargo = cli(
        CARGO,
        root,
        &["metadata", "--no-deps", "--format-version", "1"],
    );
    assert!(!cargo.status.success());
    assert!(String::from_utf8_lossy(&cargo.stderr).contains(".cargo"));

    write(
        root,
        "relative-store/config.toml",
        "[build]\ntarget-dir='override-output'\n",
    );
    for home in [PathBuf::from("relative-store"), root.join("relative-store")] {
        let output = command(
            WAFER,
            root,
            &["metadata", "--no-deps", "--format-version", "1"],
        )
        .env("WAFER_HOME", home)
        .output()
        .unwrap();
        let json: serde_json::Value = serde_json::from_str(&success(output)).unwrap();
        assert_eq!(
            json["target_directory"],
            root.join("override-output").to_str().unwrap()
        );
    }
    let output = command(
        WAFER,
        root,
        &["metadata", "--no-deps", "--format-version", "1"],
    )
    .env("WAFER_HOME", "")
    .output()
    .unwrap();
    let json: serde_json::Value = serde_json::from_str(&success(output)).unwrap();
    assert_eq!(
        json["target_directory"],
        root.join("home/default-output").to_str().unwrap()
    );

    write(root, ".wafer/config.toml", "[broken Wafer config");
    let output = cli(
        WAFER,
        root,
        &["metadata", "--no-deps", "--format-version", "1"],
    );
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Wafer configuration"));
    assert!(String::from_utf8_lossy(&output.stderr).contains(".wafer"));
}

#[test]
fn wafer_reuses_config_precedence_aliases_and_tool_specific_environment_keys() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for manifest in ["Wafer.toml", "Cargo.toml"] {
        write(root, manifest, "[package]\nname='controller'\n");
    }
    for path in ["src/lib.siox", "src/lib.rs"] {
        write(root, path, "metadata only");
    }
    write(
        root,
        "home/.wafer/config.toml",
        "[build]\ntarget-dir='global-output'\n",
    );
    write(
        root,
        ".wafer/config.toml",
        "[build]\ntarget-dir='wafer-output'\n[alias]\nprobe='metadata --no-deps --format-version 1'\n",
    );
    write(
        root,
        ".cargo/config.toml",
        "[build]\ntarget-dir='cargo-output'\n[alias]\nprobe='metadata --no-deps --format-version 1'\n",
    );
    for (binary, prefix, expected) in [
        (WAFER, "WAFER", "wafer-output"),
        (CARGO, "CARGO", "cargo-output"),
    ] {
        let json: serde_json::Value =
            serde_json::from_str(&success(cli(binary, root, &["probe"]))).unwrap();
        assert_eq!(
            json["target_directory"],
            root.join(expected).to_str().unwrap()
        );

        let mut cmd = command(binary, root, &["probe"]);
        cmd.env("WAFER_TARGET_DIR", "wafer-env-output")
            .env("CARGO_TARGET_DIR", "cargo-env-output");
        let json: serde_json::Value =
            serde_json::from_str(&success(cmd.output().unwrap())).unwrap();
        assert_eq!(
            json["target_directory"],
            root.join(if prefix == "WAFER" {
                "wafer-env-output"
            } else {
                "cargo-env-output"
            })
            .to_str()
            .unwrap()
        );

        let mut cmd = command(binary, root, &["probe"]);
        cmd.env("WAFER_BUILD_TARGET_DIR", "wafer-typed-output")
            .env("CARGO_BUILD_TARGET_DIR", "cargo-typed-output");
        let json: serde_json::Value =
            serde_json::from_str(&success(cmd.output().unwrap())).unwrap();
        assert_eq!(
            json["target_directory"],
            root.join(if prefix == "WAFER" {
                "wafer-typed-output"
            } else {
                "cargo-typed-output"
            })
            .to_str()
            .unwrap()
        );

        let mut cmd = command(
            binary,
            root,
            &["--config", "build.target-dir='cli-output'", "probe"],
        );
        cmd.env(format!("{prefix}_BUILD_TARGET_DIR"), "typed-output");
        let json: serde_json::Value =
            serde_json::from_str(&success(cmd.output().unwrap())).unwrap();
        assert_eq!(
            json["target_directory"],
            root.join("cli-output").to_str().unwrap()
        );

        let output = command(binary, root, &["probe"])
            .env(format!("{prefix}_TARGET_DIR"), "")
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains(&format!("{prefix}_TARGET_DIR")));
    }

    let output = command(WAFER, root, &["probe"])
        .env("CARGO_ALIAS_PROBE", "search should-not-run")
        .env("WAFER_ALIAS_PROBE", "locate-project --message-format plain")
        .output()
        .unwrap();
    assert_eq!(
        PathBuf::from(success(output).trim()),
        root.join("Wafer.toml")
    );
    let output = command(WAFER, root, &["probe"])
        .env("WAFER_ALIAS_PROBE", "bench")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("adapter is not implemented"));
}

#[test]
fn cargo_fix_environment_cannot_bypass_the_wafer_compiler_guard() {
    let dir = tempfile::tempdir().unwrap();
    let output = command(WAFER, dir.path(), &["build"])
        .env("__CARGO_FIX_PLZ", "127.0.0.1:1")
        .output()
        .unwrap();
    // Wafer never becomes cargo-fix's rustc proxy: this is an ordinary
    // build, which fails here for want of a manifest.
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("could not find `Wafer.toml`"), "{stderr}");
    assert!(!dir.path().join("target").exists());
}

#[test]
#[ignore = "requires actual WAFER_TEST_SIOXC and WAFER_TEST_STD"]
fn wafer_builds_and_tests_a_workspace_from_the_command_line() {
    // The everyday loop: a library with a feature-gated function, a board
    // binary depending on it under a renamed key with the feature on,
    // `wafer check`, `wafer build` and
    // `wafer test` (the binary has no tests and reports none).
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "Wafer.toml",
        "[workspace]\nmembers=['alu','board']\nresolver='3'\n",
    );
    write(
        root,
        "alu/Wafer.toml",
        "[package]\nname='alu'\nversion='0.1.0'\n[features]\nfast=[]\n",
    );
    write(
        root,
        "alu/src/lib.siox",
        "module alu; use std::math::abs; #[cfg(feature = \"fast\")] pub fn add(a: integer, b: integer) -> integer { return a + b; }\n\
         #[cfg(test)] #[test] entity AddTest {}\n\
         #[cfg(test)] impl AddTest { process { assert!(1 + 1 == 2, \"sum\"); } }\n",
    );
    write(
        root,
        "board/Wafer.toml",
        "[package]\nname='board'\nversion='0.1.0'\n[dependencies]\narith={path='../alu',package='alu',features=['fast']}\n",
    );
    write(
        root,
        "board/src/main.siox",
        "module board; use arith::add; entity Board { y: integer out } impl Board { y = add(1, 2); }\n",
    );
    #[allow(clippy::disallowed_methods)]
    let tool = |name: &str| std::env::var_os(name).unwrap_or_else(|| panic!("set {name}"));
    let mut flags = std::ffi::OsString::from("--std ");
    flags.push(tool("WAFER_TEST_STD"));
    let run = |args: &[&str]| {
        command(WAFER, root, args)
            .env("SIOXC", tool("WAFER_TEST_SIOXC"))
            .env("SIOXCFLAGS", &flags)
            // Sioxc finds the native linker for test binaries on PATH.
            .env("PATH", tool("PATH"))
            .output()
            .unwrap()
    };
    success(run(&["check"]));
    assert!(!root.join("target/debug/board.o").exists());
    // Diagnostics as Cargo reports rustc's: wrapped for `--message-format json`.
    let json = success(run(&["check", "--message-format", "json"]));
    assert!(
        json.contains("\"reason\":\"compiler-message\"") && json.contains("W-P005"),
        "{json}"
    );
    success(run(&["build"]));
    assert!(root.join("target/debug/board.o").is_file());
    let tests = success(run(&["test"]));
    assert!(tests.contains("test alu::AddTest ... ok"), "{tests}");
    assert!(tests.contains("running 0 tests"), "{tests}");
    success(run(&["build", "--release"]));
    assert!(root.join("target/release/board.o").is_file());
}

/// A workspace for the tests of compiled dependencies, and what Wafer compiles in it.
struct Compiled(tempfile::TempDir);

impl Compiled {
    fn new(files: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        for (path, text) in files {
            write(dir.path(), path, text);
        }
        Self(dir)
    }

    /// Change a file, and let its time differ from what was built before.
    fn change(&self, path: &str, text: &str) {
        std::thread::sleep(std::time::Duration::from_millis(20));
        write(self.0.path(), path, text);
    }

    fn output(&self, args: &[&str]) -> Output {
        #[allow(clippy::disallowed_methods)]
        let tool = |name: &str| std::env::var_os(name).unwrap_or_else(|| panic!("set {name}"));
        let mut flags = std::ffi::OsString::from("--std ");
        flags.push(tool("WAFER_TEST_STD"));
        command(WAFER, self.0.path(), args)
            .env("SIOXC", tool("WAFER_TEST_SIOXC"))
            .env("SIOXCFLAGS", &flags)
            .env("PATH", tool("PATH"))
            .output()
            .unwrap()
    }

    /// Run Wafer: what it printed, and the packages it compiled, sorted.
    #[track_caller]
    fn compiles(&self, args: &[&str]) -> (String, Vec<String>) {
        let output = self.output(args);
        let messages = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(output.status.success(), "{args:?}: {messages}");
        let mut compiled: Vec<String> = messages
            .lines()
            .filter_map(|line| {
                let line = line.trim_start();
                let package =
                    (line.strip_prefix("Compiling ")).or_else(|| line.strip_prefix("Checking "))?;
                Some(package.split(' ').next()?.to_owned())
            })
            .collect();
        compiled.sort();
        let printed = String::from_utf8_lossy(&output.stdout).into_owned();
        (printed, compiled)
    }
}

fn package(name: &str, version: &str, dependencies: &str) -> String {
    format!("[package]\nname='{name}'\nversion='{version}'\n[dependencies]\n{dependencies}\n")
}

#[test]
#[ignore = "requires actual WAFER_TEST_SIOXC and WAFER_TEST_STD"]
fn a_changed_library_rebuilds_what_depends_on_it_and_nothing_else() {
    let low = |step: &str| {
        format!("module low; pub fn low(a: integer) -> integer {{ return a + {step}; }}\n")
    };
    let app = "module app; use mid::mid;\n\
         #[cfg(test)] #[test] entity T {}\n\
         #[cfg(test)] impl T { process { print!(\"mid={}\\n\", mid(1)); } }\n";
    let project = Compiled::new(&[
        (
            "Wafer.toml",
            "[workspace]\nmembers=['low','mid','other','app']\nresolver='3'\n",
        ),
        ("low/Wafer.toml", &package("low", "0.1.0", "")),
        ("low/src/lib.siox", &low("1")),
        (
            "mid/Wafer.toml",
            &package("mid", "0.1.0", "low={path='../low'}"),
        ),
        (
            "mid/src/lib.siox",
            "module mid; use mid::inner::twice; pub fn mid(a: integer) -> integer { return twice(a); }\n",
        ),
        (
            "mid/src/inner.siox",
            "module mid::inner; use low::low; pub fn twice(a: integer) -> integer { return 2 * low(a); }\n",
        ),
        ("other/Wafer.toml", &package("other", "0.1.0", "")),
        (
            "other/src/lib.siox",
            "module other; pub fn other() -> integer { return 1; }\n",
        ),
        (
            "app/Wafer.toml",
            &package(
                "app",
                "0.1.0",
                "mid={path='../mid'}\nother={path='../other'}",
            ),
        ),
        ("app/src/lib.siox", app),
    ]);
    let test = ["test", "-p", "app"];
    let (printed, compiled) = project.compiles(&test);
    assert!(printed.contains("test app::T ... ok"), "{printed}");
    assert_eq!(compiled, ["app", "low", "mid", "other"]);
    assert_eq!(project.compiles(&test).1, [""; 0]);

    // Of `low` only what depends on it, through `mid`.
    project.change("low/src/lib.siox", &low("2"));
    assert_eq!(project.compiles(&test).1, ["app", "low", "mid"]);
    project.change(
        "other/src/lib.siox",
        "module other; pub fn other() -> integer { return 2; }\n",
    );
    assert_eq!(project.compiles(&test).1, ["app", "other"]);
    project.change("app/src/lib.siox", &format!("{app}// Changed.\n"));
    assert_eq!(project.compiles(&test).1, ["app"]);

    // An object is made for a library that is asked for, from its text now.
    let object = |name: &str| project.0.path().join(format!("target/debug/{name}.o"));
    assert!(!object("low").exists());
    project.compiles(&["build", "-p", "low"]);
    let first = std::fs::read(object("low")).unwrap();
    project.change(
        "low/src/lib.siox",
        &format!(
            "{}pub entity Low {{ y: integer out }} impl Low {{ y = low(3); }}\n",
            low("3")
        ),
    );
    project.compiles(&test);
    project.compiles(&["build", "-p", "low"]);
    assert_ne!(first, std::fs::read(object("low")).unwrap());
    assert_eq!(project.compiles(&["build", "-p", "low"]).1, [""; 0]);

    // A library of a library is not the program's to use, as in Cargo.
    project.change("app/src/lib.siox", &app.replace("mid::mid;", "low::low;"));
    let refused = project.output(&["check", "-p", "app"]);
    let messages = String::from_utf8_lossy(&refused.stderr);
    assert!(
        !refused.status.success() && messages.contains("low"),
        "{messages}"
    );
}

/// The language server reads this file, so its form is a contract with it.
#[test]
#[ignore = "requires actual WAFER_TEST_SIOXC and WAFER_TEST_STD"]
fn a_build_lists_the_libraries_of_each_package_for_editors() {
    let library =
        |name: &str| format!("module {name}; pub fn {name}() -> integer {{ return 1; }}\n");
    let manifest = |dependencies: &str| {
        package("app", "0.1.0", dependencies)
            + "[dev-dependencies]\nprobe={path='../probe'}\n[features]\ndefault=['wide']\nwide=[]\n"
    };
    let project = Compiled::new(&[
        (
            "Wafer.toml",
            "[workspace]\nmembers=['low','mid','probe','app']\nresolver='3'\n",
        ),
        ("low/Wafer.toml", &package("low", "0.1.0", "")),
        ("low/src/lib.siox", &library("low")),
        (
            "mid/Wafer.toml",
            &package("mid", "0.1.0", "low={path='../low'}"),
        ),
        ("mid/src/lib.siox", &library("mid")),
        ("probe/Wafer.toml", &package("probe", "0.1.0", "")),
        ("probe/src/lib.siox", &library("probe")),
        (
            "app/Wafer.toml",
            &manifest("middle={path='../mid',package='mid'}"),
        ),
        (
            "app/src/lib.siox",
            "module app; use middle::mid; this is wrong\n",
        ),
    ]);
    let root = project.0.path().canonicalize().unwrap();
    let listed = |name: &str| {
        let text = std::fs::read(root.join("target/siox-packages.json")).unwrap();
        let mut file: serde_json::Value = serde_json::from_slice(&text).unwrap();
        let packages = file["packages"].as_array_mut().unwrap();
        let directory = root.join(name);
        let mut found = packages
            .iter_mut()
            .filter(|p| p["directory"] == *directory.to_str().unwrap());
        let package = found.next().unwrap_or_else(|| panic!("{name}")).take();
        assert!(found.next().is_none());
        package
    };
    let names = |package: &serde_json::Value| -> Vec<String> {
        let libraries = package["libraries"].as_array().unwrap();
        let name = |library: &serde_json::Value| {
            let path = Path::new(library["path"].as_str().unwrap());
            assert!(path.is_absolute() && path.is_file(), "{library}");
            library["name"].as_str().unwrap().to_owned()
        };
        libraries.iter().map(name).collect()
    };

    // Also when the program itself is wrong, which is when an editor asks.
    assert!(!project.output(&["check", "-p", "app"]).status.success());
    let app = listed("app");
    assert_eq!(names(&app), ["middle"]);
    assert_eq!(app["cfg"][1], "feature=\"wide\"");
    let directories = app["libraryDirectories"].as_array().unwrap();
    assert!(Path::new(directories[0].as_str().unwrap()).is_dir());
    // A dependency is a package too: a definition leads there.
    assert_eq!(names(&listed("mid")), ["low"]);

    // A check after a test keeps what only the tests use, and another package's list.
    project.change("app/src/lib.siox", "module app; use middle::mid;\n");
    project.compiles(&["test", "-p", "app"]);
    assert_eq!(names(&listed("app")), ["middle", "probe"]);
    project.compiles(&["check", "-p", "low"]);
    project.compiles(&["check", "-p", "app"]);
    assert_eq!(names(&listed("app")), ["middle", "probe"]);
    // Until the manifest says otherwise.
    project.change("app/src/lib.siox", "module app;\n");
    project.change("app/Wafer.toml", &manifest(""));
    project.compiles(&["check", "-p", "app"]);
    assert_eq!(names(&listed("app")), [""; 0]);
}

#[test]
#[ignore = "requires actual WAFER_TEST_SIOXC and WAFER_TEST_STD"]
fn two_versions_of_a_library_are_in_one_program() {
    let alu = |add: &str| {
        format!("module alu; pub fn add(a: integer) -> integer {{ return a + {add}; }}\n")
    };
    let files = |renamed: &str, name: &str| {
        [
            ("Wafer.toml".to_owned(), {
                let mid = "mid={path='mid'}\n";
                package("app", "0.1.0", &format!("{mid}{renamed}"))
            }),
            (
                "src/lib.siox".to_owned(),
                format!(
                    "module app; use mid::mid; use {name}::add;\n\
                     #[cfg(test)] #[test] entity T {{}}\n\
                     #[cfg(test)] impl T {{ process {{ assert!(mid(1) == 11); assert!(add(1) == 21); }} }}\n"
                ),
            ),
            (
                "mid/Wafer.toml".to_owned(),
                package("mid", "0.1.0", "alu={path='../alu-1'}"),
            ),
            (
                "mid/src/lib.siox".to_owned(),
                "module mid; use alu::add; pub fn mid(a: integer) -> integer { return add(a); }\n"
                    .to_owned(),
            ),
            ("alu-1/Wafer.toml".to_owned(), package("alu", "1.0.0", "")),
            ("alu-1/src/lib.siox".to_owned(), alu("10")),
            ("alu-2/Wafer.toml".to_owned(), package("alu", "2.0.0", "")),
            ("alu-2/src/lib.siox".to_owned(), alu("20")),
        ]
    };
    for (renamed, name) in [
        ("alu={path='alu-2'}", "alu"),
        ("sum={path='alu-2',package='alu'}", "sum"),
    ] {
        let files = files(renamed, name);
        let files: Vec<_> = (files.iter())
            .map(|(path, text)| (path.as_str(), text.as_str()))
            .collect();
        let project = Compiled::new(&files);
        project.compiles(&["check"]);
        let (printed, _) = project.compiles(&["test"]);
        assert!(printed.contains("test app::T ... ok"), "{printed}");
    }
}

#[test]
#[ignore = "requires actual WAFER_TEST_SIOXC and WAFER_TEST_STD"]
fn a_program_may_have_the_name_of_its_library() {
    let project = Compiled::new(&[
        ("Wafer.toml", &package("board", "0.1.0", "")),
        (
            "src/lib.siox",
            "module board; pub fn one() -> integer { return 1; }\n",
        ),
        (
            "src/main.siox",
            "module board; entity Board { y: integer out } impl Board { y = 1; }\n",
        ),
    ]);
    project.compiles(&["check"]);
    project.compiles(&["build"]);
    // Under a name of its own it can use the library.
    project.change(
        "src/main.siox",
        "module top; use board::one; entity Board { y: integer out } impl Board { y = one(); }\n",
    );
    assert_eq!(project.compiles(&["build"]).1, ["board"]);
}

#[test]
#[ignore = "requires actual WAFER_TEST_SIOXC and WAFER_TEST_STD"]
fn wafer_new_and_init_create_siox_packages_that_build_and_test() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    #[allow(clippy::disallowed_methods)]
    let tool = |name: &str| std::env::var_os(name).unwrap_or_else(|| panic!("set {name}"));
    let mut flags = std::ffi::OsString::from("--std ");
    flags.push(tool("WAFER_TEST_STD"));
    let run = |cwd: &Path, args: &[&str]| {
        command(WAFER, cwd, args)
            .env("SIOXC", tool("WAFER_TEST_SIOXC"))
            .env("SIOXCFLAGS", &flags)
            .env("PATH", tool("PATH"))
            .output()
            .unwrap()
    };
    success(run(root, &["new", "--vcs", "none", "blinky"]));
    let manifest = std::fs::read_to_string(root.join("blinky/Wafer.toml")).unwrap();
    assert!(!manifest.contains("edition"), "{manifest}");
    assert!(!root.join("blinky/Cargo.toml").exists());
    let main = std::fs::read_to_string(root.join("blinky/src/main.siox")).unwrap();
    assert!(main.starts_with("module blinky;"), "{main}");
    success(run(&root.join("blinky"), &["build"]));
    assert!(root.join("blinky/target/debug/blinky.o").is_file());

    success(run(root, &["new", "--vcs", "none", "--lib", "my-math"]));
    let lib = std::fs::read_to_string(root.join("my-math/src/lib.siox")).unwrap();
    assert!(lib.starts_with("module my_math;"), "{lib}");
    let tests = success(run(&root.join("my-math"), &["test"]));
    assert!(tests.contains("test my_math::AddTest ... ok"), "{tests}");

    let keyword = run(root, &["new", "--vcs", "none", "entity"]);
    assert!(!keyword.status.success());
    assert!(String::from_utf8_lossy(&keyword.stderr).contains("Siox keyword"));

    write(
        root,
        "existing/lib.siox",
        "module existing; pub fn one() -> integer { return 1; }\n",
    );
    success(run(
        &root.join("existing"),
        &["init", "--vcs", "none", "--lib"],
    ));
    let manifest = std::fs::read_to_string(root.join("existing/Wafer.toml")).unwrap();
    assert!(manifest.contains("path = \"lib.siox\""), "{manifest}");
    success(run(&root.join("existing"), &["check"]));
}
