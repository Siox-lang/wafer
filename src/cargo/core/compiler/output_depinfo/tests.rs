use super::*;

#[test]
fn native_literal_paths_round_trip_without_changing_rust_rendering() {
    let root = tempfile::tempdir().unwrap();
    let depfile = root.path().join("inputs.d");
    for name in [
        "plain.siox",
        "space #cash$colon:semi;pipe|.siox",
        "back\\;semi.siox",
        "glob[ab]*?percent%.siox",
        "trailing\\",
    ] {
        let encoded = render_filename(root.path().join(name), None, true, false).unwrap();
        let target = render_filename(root.path().join("out.o"), None, true, true).unwrap();
        std::fs::write(&depfile, format!("{target}: {encoded}\n")).unwrap();
        let encoded = root.path().join("inputs.bin");
        // The translator reads this environment descriptor; it never executes it.
        let command = cargo_util::ProcessBuilder::new(std::env::current_exe().unwrap());
        fingerprint::translate_dep_info(
            &depfile,
            &encoded,
            root.path(),
            root.path(),
            root.path(),
            &command,
            true,
            &std::sync::Arc::new(std::collections::HashMap::new()),
            fingerprint::DepInfoFormat::Sioxc,
        )
        .unwrap();
        let decoded = fingerprint::parse_dep_info(root.path(), root.path(), &encoded)
            .unwrap()
            .unwrap();
        assert!(
            decoded.files.contains_key(&root.path().join(name)),
            "{name:?}"
        );
    }
    assert_eq!(
        render_filename("a b#c$d.rs", None, false, false).unwrap(),
        "a\\ b#c$d.rs"
    );
    assert_eq!(
        render_filename("base/link/../source.siox", Some("base"), true, false).unwrap(),
        "link/../source.siox"
    );
    for invalid in [
        "bad\tname",
        "bad\nname",
        "bad\rname",
        "bad\0name",
        "bad=name",
    ] {
        assert!(render_filename(invalid, None, true, false).is_err());
    }
    assert!(render_filename("wild*%.o", None, true, true).is_err());
    assert_eq!(
        render_filename("literal%.o", None, true, true).unwrap(),
        "literal\\%.o"
    );
}
