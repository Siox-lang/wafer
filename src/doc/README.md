# Retained Cargo reference manuals

Modified for Wafer: the duplicated Cargo Book, contributor book and publishing
tooling are removed. Consult the published [Cargo Book](https://doc.rust-lang.org/cargo/)
and [Contributor Guide](https://rust-lang.github.io/cargo/contrib/) for upstream
background; neither describes Wafer's supported command set.

The reference Cargo executable still embeds these manuals:

- [man/](man): templated Markdown sources.
- [man/generated_txt/](man/generated_txt): embedded plain-text help.
- [../etc/man/](../etc/man): embedded troff help for a man viewer.

Rebuild them from the workspace root with `cargo build-man`; validate unchanged
outputs with `ci/validate-man.sh`. The retained mdman crate and
xtask-build-man generate the embedded formats, not a duplicate website.
Wafer's supported behavior is documented in the root README.md and TODO.md.
