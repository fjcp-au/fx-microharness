//! The `[table] key` locator. (The typo hints are tested where they live: fx-microprotocol.)

use super::*;

#[test]
fn locate_finds_headers_and_keys_under_them() {
    let text = "[inference]\nprovider = \"a\"\n\n[inference.providers.\"a\"]\nprotocol = \"x\"\n\"api-url\" = \"u\"\n[toolbox]\nprotocol = 1\n";
    assert_eq!(locate(text, "inference", None), Some(1));
    assert_eq!(locate(text, "inference", Some("provider")), Some(2));
    assert_eq!(locate(text, "inference.providers.a", None), Some(4));
    assert_eq!(locate(text, "inference.providers.a", Some("protocol")), Some(5));
    assert_eq!(locate(text, "inference.providers.a", Some("api-url")), Some(6));
    assert_eq!(locate(text, "toolbox", Some("protocol")), Some(8));
    assert_eq!(locate(text, "inference", Some("model")), Some(1)); // not in its table: the header
    assert_eq!(locate(text, "conversation", None), None);
}

#[test]
fn annotate_names_the_file_and_line() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (dir.path().join("a.toml"), dir.path().join("b.toml"));
    std::fs::write(&a, "[toolbox]\nshell-path = \"/bin/sh\"\n").unwrap();
    std::fs::write(&b, "[inference]\n\n[inference.providers.glm]\nmodel = 3\n").unwrap();
    let m = annotate("error: invalid [inference.providers.glm] model: 3", &[&a, &b]);
    assert_eq!(m, format!("error: invalid [inference.providers.glm] model: 3\n  at {} line 4", b.display()));
    // a verb after the table is not a key: the header's line
    let m = annotate("error: [inference.providers.glm] requires api-url", &[&a, &b]);
    assert!(m.ends_with(&format!("at {} line 3", b.display())), "{m}");
    // a key it cannot find: the table's header instead
    let m = annotate("error: [inference.providers.glm] protocol must be x", &[&a, &b]);
    assert!(m.ends_with(&format!("at {} line 3", b.display())), "{m}");
    // a verb after the table is not a key
    let m = annotate("error: [toolbox] must be a table", &[&a, &b]);
    assert!(m.ends_with(&format!("at {} line 1", a.display())), "{m}");
    // nothing named, or nothing found: as it was
    assert_eq!(annotate("error: no table here", &[&a]), "error: no table here");
    assert_eq!(annotate("error: [conversation] x", &[&a, &b]), "error: [conversation] x");
}
