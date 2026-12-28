use super::*;

fn touch(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, "x").unwrap();
}

#[test]
fn a_rule_at_the_macrospace_and_the_microspace_is_listed_and_a_clear_microspace_is_not() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    touch(&base.join(".macrospace/rules/clash-probe-rule.md"));
    let clashing = base.join("clashing");
    touch(&clashing.join(".microspace/rules/clash-probe-rule.md"));
    let clear = base.join("clear");
    std::fs::create_dir_all(clear.join(".microspace")).unwrap();
    let found = refusals_of(&clashing);
    assert!(found.iter().any(|m| m.contains("rule clash-probe-rule.md is defined at the macrospace level")), "{found:?}");
    assert!(!refusals_of(&clear).iter().any(|m| m.contains("clash-probe-rule.md")));
}

#[test]
fn main_exits_1_on_a_clash_in_either_flag_form_and_2_on_a_usage_error() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    touch(&base.join(".macrospace/rules/clash-main-rule.md"));
    let clashing = base.join("clashing");
    touch(&clashing.join(".microspace/rules/clash-main-rule.md"));
    let path = clashing.display().to_string();
    let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(main(&args(&["--microspace", &path])).unwrap(), 1);
    assert_eq!(main(&args(&[&format!("--microspace={path}")])).unwrap(), 1);
    assert_eq!(main(&args(&["--bogus"])).unwrap(), 2);
    assert_eq!(main(&args(&["--microspace"])).unwrap(), 2, "a flag with no path");
}

#[test]
fn a_broken_config_tier_is_a_refusal() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    std::fs::create_dir_all(base.join(".macrospace")).unwrap();
    let ms = base.join("ms");
    std::fs::create_dir_all(ms.join(".microspace")).unwrap();
    std::fs::write(ms.join(".microspace/config.toml"), "this is = = not toml").unwrap();
    let found = refusals_of(&ms);
    assert!(found.iter().any(|m| m.starts_with("error:")), "the bad tier is refused: {found:?}");
}
