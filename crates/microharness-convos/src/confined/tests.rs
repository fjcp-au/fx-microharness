//! The harness's layer over mitp's walk: declared links, start folders and paths. The walk itself (swaps between
//! steps, hard links, removals) is tested in mitp.

use std::os::unix::fs::symlink;

use super::*;

thread_local! {
    /// run when `real_path`'s walk is done: a test swaps a folder for a link there
    static AFTER_WALK: std::cell::RefCell<Option<Box<dyn Fn()>>> = const { std::cell::RefCell::new(None) };
}

pub(super) fn after_walk() {
    AFTER_WALK.with(|hook| if let Some(f) = hook.borrow().as_ref() { f() });
}

/// a real folder holding `docs/keep`
fn world() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    std::fs::create_dir_all(root.join("docs")).unwrap();
    std::fs::write(root.join("docs/keep"), "precious").unwrap();
    (dir, root)
}

#[test]
fn an_undeclared_link_is_refused_naming_its_target() {
    let (_t, root) = world();
    symlink(root.join("docs"), root.join("linked")).unwrap();
    let e = read_file(&root.join("linked/keep")).unwrap_err();
    let refused = link_refused(&e).expect("a refusal");
    assert_eq!((refused.path.as_path(), refused.target.as_path()), (root.join("linked").as_path(), root.join("docs").as_path()));
    assert_eq!(read_file(&root.join("docs/keep")).unwrap(), b"precious");
}

#[test]
fn a_declared_link_is_followed_and_refused_once_re_pointed() {
    let (_t, root) = world();
    std::fs::create_dir_all(root.join("other")).unwrap();
    std::fs::write(root.join("other/keep"), "other").unwrap();
    symlink(root.join("docs"), root.join("declared")).unwrap();
    set_declared(Declared::new([(root.join("declared"), root.join("docs"))]));
    assert_eq!(read_sole(&root.join("declared/keep")).unwrap(), b"precious");
    std::fs::remove_file(root.join("declared")).unwrap();
    symlink(root.join("other"), root.join("declared")).unwrap();
    assert!(link_refused(&read_file(&root.join("declared/keep")).unwrap_err()).is_some());
}

#[test]
fn a_link_inside_a_declared_folder_is_judged_again() {
    let (_t, root) = world();
    std::fs::create_dir_all(root.join("secret")).unwrap();
    std::fs::write(root.join("secret/key"), "k").unwrap();
    symlink(root.join("secret"), root.join("docs/inner")).unwrap();
    symlink(root.join("docs"), root.join("declared")).unwrap();
    set_declared(Declared::new([(root.join("declared"), root.join("docs"))]));
    assert!(link_refused(&read_file(&root.join("declared/inner/key")).unwrap_err()).is_some());
}

#[test]
fn a_start_folder_reached_through_a_link_is_resolved_once() {
    let (_t, root) = world();
    let elsewhere = tempfile::tempdir().unwrap();
    let linked = std::fs::canonicalize(elsewhere.path()).unwrap().join("ms");
    symlink(&root, &linked).unwrap();
    // before it is a start folder, the link in its path is refused
    assert!(link_refused(&read_file(&linked.join("docs/keep")).unwrap_err()).is_some());
    add_start_folder(&linked);
    assert_eq!(read_file(&linked.join("docs/keep")).unwrap(), b"precious");
    assert_eq!(open(&linked.join("docs")).unwrap().path(), root.join("docs"));
}

#[test]
fn a_removal_unlinks_a_declared_link_and_never_its_target() {
    let (_t, root) = world();
    std::fs::create_dir_all(root.join("tmp")).unwrap();
    symlink(root.join("docs"), root.join("tmp/declared")).unwrap();
    set_declared(Declared::new([(root.join("tmp/declared"), root.join("docs"))]));
    let done = open(&root.join("tmp")).unwrap().remove_contents(&[]);
    assert_eq!(done.removed, 1);
    assert!(!root.join("tmp/declared").exists());
    assert_eq!(std::fs::read(root.join("docs/keep")).unwrap(), b"precious");
}

#[test]
fn a_path_that_names_no_file_is_refused() {
    assert!(open_file(Path::new("/")).is_err());
}

#[test]
fn a_real_path_is_given_only_past_links_the_walk_takes() {
    let (_t, root) = world();
    symlink(root.join("docs/keep"), root.join("last")).unwrap();
    symlink(root.join("docs"), root.join("middle")).unwrap();
    assert_eq!(real_path(&root.join("docs/./../docs/keep")).unwrap(), root.join("docs/keep"));
    assert_eq!(real_path(&root.join("docs")).unwrap(), root.join("docs"));
    assert!(link_refused(&real_path(&root.join("last")).unwrap_err()).is_some());
    assert!(link_refused(&real_path(&root.join("middle/keep")).unwrap_err()).is_some());
    assert!(real_path(&root.join("docs/gone")).is_err());
}

#[test]
fn a_real_path_is_where_the_walk_went_even_when_a_folder_is_swapped_after_it() {
    let (_t, root) = world();
    std::fs::create_dir_all(root.join("elsewhere")).unwrap();
    std::fs::write(root.join("elsewhere/keep"), "other").unwrap();
    let (docs, elsewhere) = (root.join("docs"), root.join("elsewhere"));
    AFTER_WALK.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(move || {
            std::fs::rename(&docs, docs.with_file_name("moved")).unwrap();
            symlink(&elsewhere, &docs).unwrap();
        }))
    });
    let real = real_path(&root.join("docs/keep"));
    AFTER_WALK.with(|hook| *hook.borrow_mut() = None);
    assert_eq!(real.unwrap(), root.join("docs/keep"));
}

#[test]
fn a_rewrite_sends_a_file_and_a_folder_elsewhere_and_leaves_other_paths() {
    let (_t, root) = world();
    std::fs::create_dir_all(root.join("prod")).unwrap();
    std::fs::write(root.join("prod/AGENTS.md"), "production").unwrap();
    std::fs::create_dir_all(root.join("lkg")).unwrap();
    std::fs::write(root.join("lkg/AGENTS.md"), "last known good").unwrap();
    // names this test's own folders alone: other tests of the process are not touched
    let (from, to) = (root.join("prod"), root.join("lkg"));
    // the rewrite is process-wide and stays set: harmless, as nextest runs each test in its own process and this one names only its own folder
    set_rewrite(move |p| p.strip_prefix(&from).map(|rest| to.join(rest)).unwrap_or_else(|_| p.to_path_buf()));
    assert_eq!(read_file(&root.join("prod/AGENTS.md")).unwrap(), b"last known good");
    assert_eq!(real_path(&root.join("prod/AGENTS.md")).unwrap(), root.join("lkg/AGENTS.md"));
    assert_eq!(read_file(&root.join("docs/keep")).unwrap(), b"precious");
}
