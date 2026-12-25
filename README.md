# Wafer — isolated Cargo fork

This checkout adapts Cargo for Siox, based on upstream commit
`840b83a10fb0e039a83f4d70ad032892c287570a` (Rust1.90 branch). It is separate
from the existing standalone Wafer implementation and is not a finished release.
The Rust build package/library remain named cargo to keep upstream integration
and its locked dependency graph intact. The new executable is named wafer.

Siox projects use Wafer.toml and library names directly as namespaces.

## Commands (2026-12-13)

Wafer is Cargo's command set for Siox, compiling with Sioxc:

| Works as in Cargo | Siox specifics |
| ----------------- | -------------- |
| `new`, `init` | `.siox` templates; no edition; a Siox keyword is not a package name |
| `check`, `build`, `test` | `check` writes Sioxc's `.smeta` library; `test -- -o wave.vcd` |
| `--features`, `--release`, `-p`, workspaces | each dependency compiled once, under its own features |
| renamed dependencies | `serial = { package = "my-uart" }`; two versions of a package can be in one build |
| `--message-format human\|short\|json` | Sioxc's JSON diagnostics, rendered or wrapped as `compiler-message` |
| `package`, `publish`, `search`, `info`, `owner`, `yank`, `login`, `logout`, `fetch` | your own sparse/Git registries; a version-only dependency uses `registry.default`; crates.io is never used |
| `add`, `remove`, `clean`, `pkgid`, `vendor`, `tree`, `metadata`, `update`, `generate-lockfile`, `locate-project`, `verify-project`, `version` | — |

A dependency is compiled once, to a `.smeta` library, and what uses it reads that
(`--extern`, `-L dependency=`) and not its source. A change rebuilds the library and what
depends on it. As in Cargo, a package can only use what its own manifest names, not the
dependencies of its dependencies. An object is made for a library only when the library
itself is built. Not supported: a library whose tests use a package that depends on that
library.

`check`, `build` and `test` also write `siox-packages.json` to the target directory: the
compiled libraries and features of each package. The language server finds it there, so
an editor needs no settings after the first `wafer check`.

Refused with a reason: `run`/`install` (a Siox binary target is a hardware
design object; simulate it through `wafer test` — `run` is planned), `bench`,
`doc` (no Siox documentation generator yet), `rustc`/`rustdoc` (use
`SIOXCFLAGS`), `fix`. Build scripts and Rust crate types stay rejected.

Source targets follow Cargo's layout with `.siox` instead of `.rs`: `src/lib.siox`,
`src/main.siox`, and files or `<name>/main.siox` below `src/bin/`, `examples/`,
`tests/` and `benches/`. Explicit target paths and `auto* = false` overrides
are supported. `[lib] name = "vendor"` sets the single library namespace.
Rust legacy paths and automatic `build.rs` discovery do not apply to Wafer;
explicit build scripts are rejected until their adapter exists. See TODO.md and
chat.md for the adaptation history below.

Bootstrap metadata uses Cargo's package/target/workspace shape but omits
Rust-only edition, rust-version and crate-type fields. It does not claim
byte-for-byte Rust metadata compatibility. `metadata --no-deps` does not fetch
dependencies or invoke a compiler. Full metadata uses Cargo's existing resolver,
feature selection and graph writer with actual Sioxc execution-host platform
facts; it can fetch Git dependencies and create/update Wafer.lock. Native
`--filter-platform` is supported; unimplemented cross platforms are rejected.

Wafer discovers `.wafer/config.toml` in the current directory and its ancestors,
then merges its home configuration with Cargo's existing precedence rules.
Home defaults to `~/.wafer`; `WAFER_HOME` overrides it (relative paths resolve
from the working directory, and an empty override uses the default). Typed
configuration environment keys use `WAFER_`, e.g. `WAFER_BUILD_TARGET_DIR`.
`WAFER_TARGET_DIR` provides the direct target-directory override. `--config`
and aliases retain Cargo's validation and precedence, but aliases cannot enable
unsupported commands. Cargo home/project config and `CARGO_*` configuration
overrides do not implicitly configure Wafer. Logging/profiling and completion
use `WAFER_LOG*` and `WAFER_COMPLETE`. Profiles use `WAFER_INCREMENTAL`, not
`CARGO_INCREMENTAL`. Remaining compiler/registry environment
contracts are still unadapted behind the unsupported-operation guard.

External commands use Cargo's existing discovery and execution paths with
Wafer's names: `wafer probe` searches for `wafer-probe`, never `cargo-probe`.
`WAFER_HOME/bin` (default `~/.wafer/bin`) is searched before PATH unless PATH
already places that directory explicitly. Aliases take precedence over plugins;
builtins retain their normal priority, including rejection of unadapted ones.
`wafer --list -v` shows the selected plugin path, and `wafer help probe` forwards
help through the same alias/command dispatch without Cargo's Rust manuals.
Plugins receive the command name as their first argument and `WAFER` pointing
to the active tool. Other inherited environment, current directory, argument
boundaries, exit codes and the shared jobserver protocol are preserved. No
plugin installation, registry lookup, Rust script mode or native build support
is implied. Reference Cargo continues using `cargo-*` and `CARGO`.

`wafer generate-lockfile` resolves explicit path and Git dependencies through
Cargo's resolver/Git cache and writes `Wafer.lock`, using Cargo's lock encoding.
It does not read or modify a neighbouring `Cargo.lock` and needs no compiler.
`--offline`, `--locked` and `--frozen` retain Cargo's meanings. Re-running the
generator without `--locked` intentionally re-resolves dependencies. Full
metadata conservatively reuses existing pins, including with `--offline --locked`;
ordinary build execution remains disabled. Git packages use
`Wafer.toml`, including nested packages and inherited workspace metadata.
Registries and unadapted source replacements are rejected before loading them;
disabled optional transitive dependencies retain Cargo's normal feature selection
and are not fetched. Cargo's existing source walker now uses Wafer.toml/Wafer.lock
for Git selection, nested package boundaries and include/exclude rules. Its
source-level last-modified fingerprint follows those same selected files.
Sioxc dependency sidecars feed Cargo's existing encoded dependency inputs through
a compiler-specific reader. Actual native acceptance verifies literal filenames,
package/build-root rebasing, preserved symlink aliases and old-cache preservation
on malformed input. Native units now use Cargo's existing persisted fingerprint
calculation, comparison and fresh/dirty job preparation. Actual native acceptance
covers source changes, missing outputs/sidecars, corrupt records and invalidation
of an old fingerprint before a dirty job. This is API-level freshness support,
not an enabled Siox build command. The existing job queue now accepts native
runner state and native work preparation; packaging and fetch remain unadapted.
Sioxc does not report observed source checksums, so global checksum-freshness
remains rejected. Its native link-input role records receive adapter-measured
cache snapshots instead; normal source mtime checks remain active.

`wafer update` uses Cargo's existing update resolver and lockfile writer. Package
selection (`SPEC` or `-p`), `--precise` Git revisions, `--recursive`, `--workspace`,
`--offline`, `--locked` and `--frozen` retain the shared Cargo behavior. Targeted
Git updates can refresh transitive Git sources, while unrelated root dependencies
stay pinned. `--dry-run` may populate the Git cache but does not write the project
lockfile, including when none exists. These operations need no compiler and do
not edit manifests or a neighboring Cargo.lock. Registry requests are rejected
before connection; `--breaking` manifest upgrades remain explicitly unsupported.
Paired executable tests compare real revisions and lockfile contents against the
reference Cargo executable, including failures and unavailable-source offline reuse.

The compiler adapter API selects `SIOXC`, then `build.sioxc` (including
`WAFER_BUILD_SIOXC`), then `sioxc` on PATH. It queries Sioxc's own verbose
version, execution-host cfg facts, native target and default artifact filenames.
The executable is resolved against the query process's effective PATH and pinned
to an absolute path before queries or native invocations. Artifact namespaces and
persisted fingerprints include a streamed SHA256 of its contents, so embedded
core/runtime or ABI-feature changes do not hide behind an unchanged release.
Fingerprints also track the compiler command's effective configured environment,
PATH, platform loader search path and working directory. Reordering configuration
or changing a value overridden by a built-in package variable does not rebuild;
changing an effective configured value or search path does. Native test-unit
fingerprints also query Sioxc's selected linker driver using the unit's effective
environment/cwd and hash its absolute path and file bytes. Actual native
acceptance changes a real driver without changing its size, mtime or version
output, verifies a rebuild in the same cache slot, then fresh skips. Wafer does
not guess a driver name or query it for object-only work. This needs the
compiler-owned `--print=linker,linker-env` extension; older interfaces fail
explicitly for native test compilation rather than silently omitting inputs.
The compiler declares inherited link-environment names; Wafer hashes their
effective unit-command values, distinguishing unset from empty and honoring
configured overrides. Values are neither printed by the query nor stored as
plaintext fingerprint records. This covers known Clang/GNU link inputs, not
arbitrary wrapper/plugin environment contracts.
Tracked native test work now also requires compiler-reported native link inputs:
actual startup objects, linker scripts/libraries, Clang child executables and
reported configurations. Their paths feed the same dependency rule/encoded
cache. Cargo's existing streamed SHA256 and stale-file checker compare those
bytes independently of size/mtime, without another cache engine. Object-only
and Rust behavior is unchanged. The raw sidecar reports roles/paths, not fake
compiler-observed checksums; these cache snapshots assume stable external
inputs during compilation. GNU-style dependency reports and LLVM's quoted
verbose command format are recognized; unsupported reports and runtime-source
fallback tracking fail explicitly rather than returning a partial cache key.
Newly shadowing libraries/configs, nested response/config files, arbitrary
wrapper/plugin environment, loaded shared libraries, fallback headers and
remaining execution inputs still need integration before this can be treated
as a complete native build-cache identity.
Dependency filtering uses the execution host and its matching cfg facts, not
LLVM's potentially different native design triple. This requires the new
compiler-owned `-vV`/`--print` interface in the local `feat/toolchain-queries`
compiler branch; released/current older compilers are rejected rather than
treated as Rust. The shared root/dependency unit planners now accept Sioxc
platform data without Rust sysroots or crate-format probes. One build-context
planning implementation serves both compilers; `create_sioxc_bcx` exposes the
Sioxc context and the explicit unit-graph CLI prints that plan. Native acceptance
covers versioned library units, features, profiles and target filters through
Cargo's existing planner and host-unit deduplication. Rust std/MSRV handling
remains Rust-specific. Public `ops::compile`/`compile_with_exec` now select the
compiler from the workspace and use the same `BuildRunner::compile` entry point
and recursive unit/fingerprint/job pipeline. The build command's unit-graph path
also uses this entry rather than manually constructing a native context.
Typed compiler hooks
prepare actual Rust or Sioxc work and retain Rust-only build-script/doc handling.
The same queue supplies dependency ordering, jobserver limits and failure handling.
Configured Sioxc flags use Cargo's existing precedence: `WAFER_ENCODED_SIOXCFLAGS`
(unit-separator encoded), then `SIOXCFLAGS` (space separated), then the native
`target.<host>.sioxcflags` plus matching `target.'cfg(...)'.sioxcflags`, then
`build.sioxcflags`. Typed configuration environment keys use `WAFER_`, including
`WAFER_BUILD_SIOXCFLAGS`; arrays merge according to Cargo's existing rules.
Explicit `--target <host>` retains Cargo's separate host-artifact flag handling.
Rust flag inputs do not configure Sioxc, and selected Siox flags participate in
the shared unit identity. Native work forwards supported semantic flags (`--std`,
structural `--top`, lint levels, debug and verbose), while Wafer owns source,
output, dep-info and mode arguments. Output/query overrides and unknown switches
fail before build layouts. Only opt-level0/full-debug and human diagnostics are
currently mapped; other optimization/debug profiles, Rust backend flags and
native JSON diagnostics fail explicitly. Native work validation runs before
layout creation. Non-default `build.warnings` policies also fail explicitly until
structured diagnostic handling is mapped; native lint flags remain available.
Siox manifests do not receive Rust's missing-edition warning; reference Cargo
retains it. CLI build/check/test execution remains
disabled until complete input/cache and library contracts are ready.
Compiled-library formats are not emulated.

Embedded users can construct a sandboxed Wafer context with
`GlobalContext::new_wafer(shell, cwd, home)`; the existing `new` remains Cargo's
constructor. Neither requires changing the process directory or environment.

`ops::run_tests` now uses the same workspace compile entry and Cargo test loop
for native tests. Sioxc batches `#[test]` entities into each target executable;
Wafer does not rediscover entities or supply a second simulation engine. Actual
API acceptance covers independent library/integration-test workspace targets,
native listing/filtering, VCD output, fresh skips, no-run, fail-fast and
no-fail-fast. Native planning does not add Rust doctest units. Quiet tool output
does not inject Rust libtest's `--quiet` flag or accidentally filter out all tests.
The native harness currently accepts one name filter, `--list`, and
`-o`/`--output` waveform paths. Unsupported flags such as `--nocapture`, `--exact`
and `--ignored` are rejected before compiler lookup rather than silently selecting
zero tests. Rust harness arguments, including quiet/`--nocapture`, pass through
unchanged. This is API-level support, not an enabled `wafer test` command.
An ordinary native object still needs a structural root; it is not a reusable
multi-entity library archive; dependents use the compiled library beside it.

The shared `Compilation` setup can prepare either compiler's process and native
target commands. Sioxc processes receive `WAFER_*` package/unit variables and
the active `WAFER` executable; Cargo retains its `CARGO_*` environment. Rust
wrappers, sysroot search paths and documentation commands stay Rust-only.
Native compiler commands preserve the configured loader environment used by
queries rather than adding Rust plugin/dependency search paths. Native target
execution retains the existing artifact search-path setup.
The shared `BuildRunner` also prepares Sioxc jobservers, layouts, output caches
and collision checks. Its dry-run collects native design objects separately
from executable tests; unsupported artifacts and Rust LTO options fail before
layout creation. The native work adapter now supplies validated invocation
arguments, uses the shared Executor and streamed diagnostic cache, collects real
sidecars with invocation-time anchors, and requires a nonempty regular artifact
before updating fingerprints. Native diagnostics remain native human text,
never synthetic rustc JSON. This API support does not enable CLI builds.

The artifact adapter also uses Cargo's `CompilationFiles` hashes,
output-name cache and planned uplift/export paths, probing Sioxc's actual native object/test
filenames instead of inventing Rust library formats. Its package/version/mode/
feature/flag namespaces include compiler executable identity but are not a
complete toolchain key. External-tool/input tracking and wider profile/diagnostic
support remain required.
Native objects use Cargo's actual uplift/export work on dirty and fresh jobs,
including restoring deleted destinations without recompiling. Queue acceptance runs independently emitted native
objects and test binaries with one/two-job limits, fresh skips, dependency rebuilds,
failed-prerequisite blocking and keep-going. It also verifies Sioxc timing reports
and preserves Cargo's Rust timing report. Native acceptance verifies actual outputs
and unit namespace separation; it does not claim complete toolchain freshness.

Uplifted native artifacts also receive aggregate `.d` files through Cargo's
existing transitive input collector. These are for external build systems, not
the strict compiler-sidecar reader: `build.dep-info-basedir` may make their paths
relative. Native output preserves symlink/parent-traversal aliases, quotes literal
Make filenames, avoids rewriting unchanged content and atomically replaces the
requested output entry without modifying an unrelated symlink target. Source/
artifact collisions and incomplete native input collection fail without deleting
the input. Actual GNU Make acceptance checks fresh/stale inputs, literal dollar
expansions, spaces, punctuation, wildcards and backslashes; Rust rendering is
unchanged. Unrepresentable Make paths are rejected rather than silently altered.

Actual compiler-query acceptance is opt-in, not a fake compiler script or an
implicit passing skip: set `WAFER_TEST_SIOXC` to that compiler binary and run
`cargo test -p cargo --test sioxc_toolchain -- --ignored` plus
`cargo test -p cargo --lib actual_sioxc_selection -- --ignored`.
Full metadata comparisons and the Cargo reference native build additionally
need `WAFER_TEST_RUSTC` pointing to the actual Rust1.90 compiler:
`cargo test -p cargo --test wafer_metadata -- --ignored`.
Both compiler paths are also required for the shared planner acceptance:
`cargo test -p cargo --lib unit_generator::tests -- --ignored`.
Dependency-sidecar acceptance additionally needs `WAFER_TEST_STD` pointing to
the actual Siox std checkout:
`cargo test -p cargo --lib fingerprint::dep_info::tests -- --ignored`.
Native shared-process acceptance uses the same compiler/std variables:
`cargo test -p cargo --lib compiler::compilation::tests -- --ignored`.
Shared runner preparation/dry-run acceptance uses those same variables:
`cargo test -p cargo --lib compiler::build_runner::tests -- --ignored`.
Shared native fingerprint acceptance uses them too:
`cargo test -p cargo --lib compiler::fingerprint::tests -- --ignored`.
Native scheduling acceptance uses the same compiler/std variables:
`cargo test -p cargo --lib compiler::job_queue::tests -- --ignored`.
Shared compile-entry/flag/output acceptance uses them too:
`cargo test -p cargo --lib compiler::sioxc::tests -- --include-ignored`.
The aggregate-output acceptance in that group also requires actual GNU Make.

Adapter validation: 26 executable CLI/Git/metadata/planning/help tests, four source-tracking
regressions covering both tools, two actual Sioxc toolchain integration
tests and 186 library tests (including 143 upstream Cargo tests and the explicitly
enabled native compiler-selection, shared-planning, process-setup, artifact, runner,
fingerprint, scheduling, work-preparation, environment, aggregate-output and public
workspace/test API and native tool/config/library input tests) pass, along with
formatting and strict relevant-target Clippy. Metadata/unit graphs and features match Cargo, Git pins
are retained, and the reference Cargo binary still builds/runs a native path
dependency project, its build script, unit test, doctest and timing report. API-level native
compilation is exercised; this is not complete Cargo-compatible Siox project-build
support or an enabled build command. The full
upstream Cargo integration suite is not yet validated. The
local compiler extension on1585420 passes its report-decoder unit test and21
query/sidecar/native/Make integrations in each default/bitpack mode, plus strict
Clippy. This is not its required full actual-checkout gate: the last full base
had five corpus failures, and the refreshed full gate remains unproven. Compiler
changes stay local under the user's full-green requirement.

Preserve upstream LICENSE-MIT/LICENSE-APACHE and applicable third-party notices.
Cargo dependencies include MPL components; actual binary notice/source
obligations need a distribution audit. No upstream endorsement is implied.

## Repository layout and build

The fork retains Cargo's shared/reference implementation and regression suites
in src/, crates/, credential/ and tests/. The Rust-org release/publishing bots,
triage setup, benchmark capture crates/snapshots and duplicated website/books
are removed (181 tracked files and six workspace packages in the initial pass).
The follow-up removes four standalone packages not used by the shared engine:
`build-rs` and its test library, the local `home` source copy, and the optional
1Password credential executable. Cargo still uses the pinned registry `home`
dependency and its built-in platform credential backends. The unused Cargo-only
static Bash/Zsh completion scripts are removed; shared dynamic completion stays.
The two passes remove 37 lockfile package entries without adding or upgrading
any retained package identity. Reference behavior and regression suites remain;
this is not a removal of Cargo's build-script or credential support.
Embedded reference help manuals and their generator remain under
src/doc/man/, src/etc/man/, crates/mdman/ and crates/xtask-build-man/.
The public [Cargo Book](https://doc.rust-lang.org/cargo/) and
[Contributor Guide](https://rust-lang.github.io/cargo/contrib/) remain available
upstream; they do not describe Wafer support.

Build the fork with Rust 1.90.0, a C toolchain, Git and the native library
development prerequisites for curl/OpenSSL. On Unix, pkg-config locates system
libraries; vendored-openssl is available when system OpenSSL is not used.
From this checkout:

```sh
cargo +1.90.0 build --locked -p cargo --bin wafer
```

The reference Cargo executable is built with `--bin cargo`. For heavy local
work, run these commands through ../siox/scripts/guarded-run.sh as required by
HOUSERULES.md. See CONTRIBUTING.md for the verification and commit rules.
CI uses Rust1.90, selected self-contained Cargo/Wafer regressions, a real Rust
reference build/test/doctest, strict Clippy and manual-generation checks. Native
Sioxc acceptance is explicitly separate while its query interface is unreleased;
ignored native tests are not counted as passing CI coverage.
Cleanup acceptance also verifies every retained command's embedded plain-text
help without a viewer, seven mdman regressions and unchanged regenerated manuals.

## License and origin

This is an independent modified fork of rust-lang/cargo at
840b83a10fb0e039a83f4d70ad032892c287570a, not an official Cargo release.
Upstream history remains in Git. Cargo is dual MIT/Apache-2.0 licensed; preserve
[LICENSE-MIT](LICENSE-MIT), [LICENSE-APACHE](LICENSE-APACHE) and
[LICENSE-THIRD-PARTY](LICENSE-THIRD-PARTY).
This product includes software developed by the OpenSSL Project for use in the
OpenSSL Toolkit (https://www.openssl.org/). In binary form it includes software
under GNU GPL version2 with a linking exception, available from
[libgit2 upstream](https://github.com/libgit2/libgit2).
Third-party binary distribution obligations still need the audit listed above.

