# Contributing to Wafer

Modified for Wafer: this isolated fork adapts Cargo for Siox.
Read [HOUSERULES.md](HOUSERULES.md),
[README.md](README.md), [TODO.md](TODO.md) and the latest [chat.md](chat.md)
before changing it. Log ownership before shared edits; preserve other work.

Reuse the existing resolver, configuration, planner and build queue. Keep the
Cargo executable as a regression reference; Sioxc owns all language processing.
The Rust build manifest is Cargo.toml; Siox projects use Wafer.toml.

Use Rust 1.90.0. Run formatting, selected Cargo/Wafer tests and strict Clippy
before committing; actual compiler changes also require native acceptance.
Launch heavy local checks through ../siox/scripts/guarded-run.sh and inspect
the terminal service result. README.md lists the compiler acceptance inputs.
CI runs self-contained checks and the real Rust reference build, not the
unreleased Sioxc acceptance gate or the full upstream integration suite.

Preserve upstream licenses/notices, mark modified upstream files, and include
a scoped Completion estimate in each commit. Push only when requested.

For upstream design background, use the [Cargo Contributor Guide](https://rust-lang.github.io/cargo/contrib/).
Report fork issues to [Siox-lang/wafer](https://github.com/Siox-lang/wafer/issues),
not the Rust Cargo project.
