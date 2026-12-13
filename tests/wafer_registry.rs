//! Wafer against a self-hosted registry: Cargo's registry protocol (sparse
//! index + publish API) with Siox packages, never crates.io.

use cargo_test_support::registry::RegistryBuilder;
use cargo_test_support::{cargo_test, paths};
use std::ffi::OsString;
use std::path::Path;
use std::process::{Command, Output};

fn write(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

#[allow(clippy::disallowed_methods)]
fn tool(name: &str) -> OsString {
    std::env::var_os(name).unwrap_or_else(|| panic!("set {name}"))
}

fn wafer(cwd: &Path, home: &Path, token: &str, args: &[&str]) -> Output {
    let mut flags = OsString::from("--std ");
    flags.push(tool("WAFER_TEST_STD"));
    Command::new(env!("CARGO_BIN_EXE_wafer"))
        .current_dir(cwd)
        .env_clear()
        .env("HOME", home)
        .env("WAFER_HOME", home.join(".wafer"))
        .env("PATH", tool("PATH"))
        .env("SIOXC", tool("WAFER_TEST_SIOXC"))
        .env("SIOXCFLAGS", flags)
        .env("WAFER_REGISTRIES_SIOX_TOKEN", token)
        .args(args)
        .output()
        .unwrap()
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

#[cargo_test]
#[ignore = "requires actual WAFER_TEST_SIOXC and WAFER_TEST_STD"]
fn publish_to_a_self_hosted_registry_then_depend_on_it_by_version() {
    let registry = RegistryBuilder::new()
        .http_index()
        .http_api()
        .alternative_named("siox")
        .no_configure_token()
        .build();
    let root = paths::root().join("wafer");
    let home = root.join("home");
    let token = registry.token().to_string();
    // The registry is the user's own: named in config, and made the default
    // so a dependency with only a version comes from it.
    write(
        &root,
        ".wafer/config.toml",
        &format!(
            "[registry]\ndefault = \"siox\"\n[registries.siox]\nindex = \"{}\"\n",
            registry.index_url()
        ),
    );
    write(
        &root,
        "uart/Wafer.toml",
        "[package]\nname='my-uart'\nversion='0.1.0'\ndescription='a UART'\nlicense='MIT'\n",
    );
    write(
        &root,
        "uart/src/lib.siox",
        "module my_uart; use my_uart::rates::fast; pub fn baud() -> integer { return fast(); }\n",
    );
    write(
        &root,
        "uart/src/rates.siox",
        "module my_uart::rates; pub fn fast() -> integer { return 115200; }\n",
    );
    success(wafer(&root.join("uart"), &home, &token, &["publish"]));

    // A dependent picks it up by version, renamed, and records the registry.
    write(
        &root,
        "app/Wafer.toml",
        "[package]\nname='app'\nversion='0.1.0'\n[dependencies]\nserial={package='my-uart',version='0.1'}\n",
    );
    write(
        &root,
        "app/src/lib.siox",
        "module app; use serial::baud;\n\
         #[cfg(test)] #[test] entity Rate {}\n\
         #[cfg(test)] impl Rate { process { assert!(baud() == 115200, \"rate\"); } }\n",
    );
    let tests = success(wafer(&root.join("app"), &home, &token, &["test"]));
    assert!(tests.contains("test app::Rate ... ok"), "{tests}");
    let lock = std::fs::read_to_string(root.join("app/Wafer.lock")).unwrap();
    assert!(
        lock.contains(&format!("registry+{}", registry.index_url())) || lock.contains("sparse+"),
        "{lock}"
    );
    assert!(!lock.contains("crates.io"), "{lock}");
    let info = success(wafer(
        &root.join("app"),
        &home,
        &token,
        &["info", "my-uart"],
    ));
    assert!(
        info.contains("my-uart") && info.contains("a UART"),
        "{info}"
    );

    // Without a default registry there is nowhere to look: never crates.io.
    write(&root, ".wafer/config.toml", "");
    let output = wafer(&root.join("app"), &home, &token, &["update"]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("Wafer has no public registry"), "{stderr}");
}
