# Cargo-based Wafer adaptation

- [x] Bootstrap the isolated fork and a Wafer executable; preserve upstream Cargo.
- [x] Remove upstream-only release/triage/publishing tools, benchmark captures and
  duplicate books; retain shared crates, reference tests and embedded help.
  Replace Rust-org CI with pinned fork checks; native acceptance remains explicit.
- [x] Remove unused standalone build-script helper/test packages, the unused
  local home crate, optional 1Password executable and Cargo-only static shell
  completions; keep active dependencies, credentials, reference tests and notices.
- [x] Discover Wafer.toml, workspace members and inherited metadata using Cargo code.
- [x] Infer Siox library/test/binary/example/benchmark paths using Cargo's discovery.
- [x] Isolate Wafer home/project config and typed configuration environment keys.
- [x] Resolve explicit path/Git dependencies into Wafer.lock using Cargo's resolver/cache/encoder;
  honor offline/locked/frozen and reject registry access before connections.
- [x] Enable path/Git `wafer update` through Cargo's existing update implementation;
  verify selective/recursive/exact-revision/workspace changes, first-lock dry runs,
  offline/locked behavior and manifest/lockfile isolation against reference Cargo.
- [x] Produce full metadata through Cargo's existing graph/feature resolver using
  actual Sioxc host facts; conservatively reuse path/Git lock resolutions.
- [x] Select source/freshness inputs through Cargo's existing filesystem/Git walker
  with active manifest/lock names, nested boundaries and include/exclude rules.
- [x] Share root/dependency unit planning and host-unit deduplication with Sioxc;
  verify versioned libraries, features, native cfg, filters and profiles via API.
- [x] Use one shared build-context planner for both compilers and expose explicit
  `build --unit-graph` CLI planning; preserve Rust std/MSRV and reject unsupported options.
- [x] Decode actual compiler-owned Sioxc dependency sidecars into Cargo's shared
  encoded input format; verify rebasing, aliases and corruption handling via native API tests.
- [x] Select configured Sioxc flags through Cargo's shared precedence and unit identity;
  verify encoded/plain environments, config arrays, native cfg and host isolation.
- [x] Share compiler/native process environment setup through Cargo's `Compilation`;
  verify actual Sioxc object/test/VCD execution, package variables and Rust-only guards.
- [x] Share native artifact names/unit namespaces/output-name caching and planned
  uplift/export paths through `CompilationFiles`; verify real object/test outputs.
- [x] Share runner state, jobserver/layout preparation and dry-run output collection;
  distinguish native objects from executables and reject unsupported artifacts/LTO early.
- [x] Include actual compiler executable contents in unit namespaces and fingerprints;
  verify identical versions/sizes/mtimes cannot conceal changed executable bytes.
- [x] Share persisted fingerprint comparison and fresh/dirty job preparation for native
  units; verify real inputs, missing/corrupt sidecars and interrupted-job invalidation.
- [x] Share the actual queue/jobserver/drain paths for native work; verify one/two-job
  limits, ordering, fresh skips, rebuilds, failures/keep-going and both compilers' timings.
- [x] Use one high-level compile entry with typed compiler work hooks; verify actual
  Sioxc flags/source paths, sidecars, cached diagnostics, force rebuilds and artifact
  uplift/export on dirty/fresh jobs. Preserve Rust custom builds and doctests.
- [x] Track effective configured native compiler environment, PATH, loader search
  path and cwd in the existing config fingerprint; preserve query/compile loader
  consistency and verify stable/rebuilt jobs without rewriting source.
- [x] Hash the compiler-reported native linker driver using the test unit's
  effective environment/cwd; verify changed real driver bytes invalidate the
  same cache slot despite identical size/mtime/version, then fresh skips.
- [x] Hash compiler-declared inherited Clang/GNU link-environment inputs using
  effective unit values, not a duplicated adapter list. Verify unset/empty,
  forced override precedence, real ELF runpaths, fresh skips and native VCD.
- [x] Feed actual native linker-read files and reported child tools/configs into
  the same sidecar/encoded cache. Reuse Cargo's SHA256/stale-file checks for
  those roles while keeping source mtime/Rust behavior; verify real copied
  library/child/config byte changes, fixed timestamps, fresh skips and VCD.
- [x] Reuse Cargo's transitive input walker for native aggregate dep-info; verify
  literal GNU Make freshness, unchanged-file mtimes, relative paths, symlink
  target preservation and source-slot safety, including failed input collection.
- [x] Select the compiler through the public workspace compile API and use the
  same entry for CLI unit graphs; preserve Rust compilation and native freshness.
- [x] Reuse Cargo's test loop for native API batches/filter/list/VCD/no-run and
  fail-fast/no-fail-fast; avoid Rust doctest units/flags and reject unsupported
  native arguments before compilation, preserving actual Rust harness behavior.
- [x] Reuse Cargo's external-command discovery/dispatch for wafer-* plugins,
  including home/PATH precedence, aliases/help/listing, byte-preserving argv,
  tool-env isolation, exit codes and actual jobserver handles. Keep unadapted
  builtins/Rust scripts blocked and reference Cargo behavior unchanged.
- Complete remaining compiler/registry environment contracts.
- Complete native build-cache input tracking. Add compiler-owned execution inputs
  beyond the captured compiler/driver bytes, source/std sidecars and actual
  native link-file/tool/config records. Cover lookup-directory/negative inputs, nested response/config files,
  arbitrary wrapper/plugin environment, loaded shared libraries and fallback headers
  before enabling builds. Audit inherited immutable-source assumptions as well.
- Map remaining native profiles/options and structured diagnostics; no rustc spoofing.
- [x] Compile each Siox dependency once and reuse it (`--extern`, `-L dependency=`),
  with identities of their own for two versions; verify what a change rebuilds.
- Build the tests of a library that use a package depending on that library.
- Complete native harness option compatibility and CLI test discovery/execution;
  preserve the distinction between simulation tests and structural root selection.
- [x] Tell the language server what each package uses (`target/siox-packages.json`).
- Carry project-config/LSP boundary and output safety from the existing Wafer.
- Verify inherited resolution/features/Git/lock/update/profile/scheduling behavior.
- Define Siox registry boundaries; servers and publishing remain later work.
- Audit actual redistributed dependencies/notices and validate Windows/macOS.

This is a new integration effort, not the earlier standalone Wafer's60% estimate.
Copying upstream functionality does not prove it works with Siox.

Verified adapter: 30 executable CLI/Git/metadata/planning/help/plugin tests, four source-tracking
regressions for both tools, two actual Sioxc toolchain integrations,
188 library tests (143 upstream, native selection/planning/dep-info/process/artifacts/runner/fingerprints/scheduling/work/environment/aggregate output/public workspace/test API/tool/config/library/environment inputs explicitly enabled), formatting
and strict relevant-target Clippy, including a real Cargo reference native build.

Current adapter acceptance: 224 selected tests pass. Cleanup separately passed
its215 selected adapter tests plus seven mdman tests;
manual regeneration is unchanged and strict Clippy includes both retained
manual-tool crates. CI runs the self-contained subset plus the real Rust
reference test; Sioxc acceptance remains an explicit separate local gate.
