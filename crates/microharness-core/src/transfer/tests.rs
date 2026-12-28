//! The transfer folder through its confined handle: a link at it, or on the way to it, deletes and writes nothing.

use std::os::unix::fs::symlink;

use microharness_config::config::tests::{micro_unloaded, Micro, TierWrite};
use super::*;

/// a microspace whose config says `transfer_row` (a TOML value for MICA_TRANSFER_DIR) or the default, loaded
fn loaded(transfer_row: Option<&str>) -> Micro {
    let m = micro_unloaded();
    let row = transfer_row.map(|p| format!("[toolbox.env]\nMICA_TRANSFER_DIR = {{ path = \"{p}\" }}\n")).unwrap_or_default();
    m.env.write_tier("ms/.microspace/config.toml", &format!("{row}[inference]\nallowed-providers = \"all\"\n"));
    crate::reload_config().unwrap();
    m
}

/// a folder outside the transfer folder that holds `precious`, and whether it still does
fn precious(m: &Micro) -> (PathBuf, impl Fn() -> bool) {
    let keep = m.root.join("docs");
    std::fs::create_dir_all(&keep).unwrap();
    std::fs::write(keep.join("precious"), "x").unwrap();
    let probe = keep.clone();
    (keep, move || probe.join("precious").exists())
}

#[test]
fn the_folder_is_made_swept_and_written_through_the_handle() {
    let m = loaded(None);
    crate::startup::ensure_transfer_dir();
    let transfer = m.dotdir().join("transfer");
    assert!(transfer.is_dir() && refusal().is_none());
    std::fs::write(transfer.join(".gitignore"), "*\n!.gitignore\n").unwrap();
    std::fs::create_dir_all(transfer.join("junk/deep")).unwrap();
    std::fs::write(transfer.join("junk/deep/x"), "x").unwrap();
    write_new("a.png", b"png").unwrap();
    assert_eq!(std::fs::read(transfer.join("a.png")).unwrap(), b"png");
    assert!(write_new("a.png", b"again").is_err(), "an existing name is never overwritten");
    assert!(write_new("../escape.png", b"x").is_err() && write_new("d/e.png", b"x").is_err());
    crate::startup::sweep_transfer_dir();
    let left: Vec<_> = std::fs::read_dir(&transfer).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(left, [".gitignore"]);
}

#[test]
fn a_link_at_the_transfer_folder_is_refused_deletes_nothing_and_is_said() {
    let m = loaded(None);
    let (keep, intact) = precious(&m);
    std::fs::write(keep.join("other"), "x").unwrap();
    let _ = std::fs::remove_dir_all(m.dotdir().join("transfer"));
    symlink(&keep, m.dotdir().join("transfer")).unwrap();
    crate::startup::ensure_transfer_dir();
    crate::startup::sweep_transfer_dir();
    let why = refusal().expect("refused");
    assert!(why.contains("is a link to") && why.contains("docs"), "{why}");
    assert!(handle().is_none());
    assert!(intact() && keep.join("other").exists());
    // nothing is attached or promoted through it either
    assert!(write_new("x.png", b"x").is_err());
    assert!(!keep.join("x.png").exists());
    let dest = tempfile::tempdir().unwrap();
    assert!(!promote("precious", &Dir::open_root(dest.path()).unwrap()));
    assert!(intact());
}

#[test]
fn a_link_below_the_root_on_the_way_to_a_custom_folder_is_refused() {
    let m = loaded(Some("$/tmp/xfer"));
    let (keep, intact) = precious(&m);
    std::fs::create_dir_all(keep.join("xfer")).unwrap();
    std::fs::write(keep.join("xfer/orphan"), "x").unwrap();
    let _ = std::fs::remove_dir_all(m.root.join("tmp"));
    symlink(&keep, m.root.join("tmp")).unwrap(); // `$/tmp` linked to `$/docs`, inside the same root
    crate::startup::ensure_transfer_dir();
    crate::startup::sweep_transfer_dir();
    assert!(refusal().is_some_and(|why| why.contains("is a link to")));
    assert!(intact() && keep.join("xfer/orphan").exists(), "the link's target was swept");
}

#[test]
fn a_custom_folder_below_the_root_is_made_and_swept() {
    let m = loaded(Some("$/tmp/xfer"));
    crate::startup::ensure_transfer_dir();
    assert!(m.root.join("tmp/xfer").is_dir() && refusal().is_none());
    std::fs::write(m.root.join("tmp/xfer/orphan"), "x").unwrap();
    crate::startup::sweep_transfer_dir();
    assert_eq!(std::fs::read_dir(m.root.join("tmp/xfer")).unwrap().count(), 0);
}

#[test]
fn a_link_swapped_in_after_the_start_is_not_followed() {
    // the folder was opened at start; an agent then moves it away and plants a link at its name
    let m = loaded(None);
    let (keep, intact) = precious(&m);
    crate::startup::ensure_transfer_dir();
    let transfer = m.dotdir().join("transfer");
    std::fs::write(transfer.join("orphan"), "x").unwrap();
    std::fs::rename(&transfer, m.dotdir().join("moved")).unwrap();
    symlink(&keep, &transfer).unwrap();
    crate::startup::sweep_transfer_dir();
    assert!(intact());
    assert!(!m.dotdir().join("moved/orphan").exists(), "the handle swept the folder it opened");
    write_new("late.png", b"x").unwrap();
    assert!(!keep.join("late.png").exists() && m.dotdir().join("moved/late.png").exists());
}

#[test]
fn only_a_regular_file_is_promoted_and_by_a_plain_name() {
    let m = loaded(None);
    let (keep, intact) = precious(&m);
    crate::startup::ensure_transfer_dir();
    let transfer = m.dotdir().join("transfer");
    std::fs::write(transfer.join("a.png"), "a").unwrap();
    std::fs::create_dir_all(transfer.join("adir.png")).unwrap();
    symlink(keep.join("precious"), transfer.join("link.png")).unwrap();
    let dest_dir = m.root.join("dest");
    std::fs::create_dir_all(&dest_dir).unwrap();
    let dest = Dir::open_root(&dest_dir).unwrap();
    assert!(promote("a.png", &dest));
    for refused in ["adir.png", "link.png", "../docs/precious", "missing.png", ".."] {
        assert!(!promote(refused, &dest), "{refused}");
    }
    assert_eq!(std::fs::read_to_string(dest_dir.join("a.png")).unwrap(), "a");
    assert_eq!(std::fs::read_dir(&dest_dir).unwrap().count(), 1);
    assert!(intact() && transfer.join("adir.png").is_dir());
}

/// promote `name` into a fresh folder, running `swap` between the kind check and the rename; whether it moved, and the folder
fn promote_with_swap(name: &str, swap: impl Fn(&Dir, &OsStr) + 'static) -> (bool, tempfile::TempDir) {
    let dest_dir = tempfile::tempdir().unwrap();
    let dest = Dir::open_root(dest_dir.path()).unwrap();
    AFTER_KIND.with(|hook| *hook.borrow_mut() = Some(Box::new(swap)));
    let moved = promote(name, &dest);
    AFTER_KIND.with(|hook| *hook.borrow_mut() = None);
    (moved, dest_dir)
}

#[test]
fn a_link_swapped_in_between_the_check_and_the_rename_is_neither_followed_nor_kept() {
    let m = loaded(None);
    let (keep, intact) = precious(&m);
    crate::startup::ensure_transfer_dir();
    std::fs::write(m.dotdir().join("transfer/a.png"), "a").unwrap();
    let target = keep.join("precious");
    let (moved, dest_dir) = promote_with_swap("a.png", move |dir, name| {
        dir.remove_entry(name).unwrap();
        symlink(&target, dir.join(name)).unwrap();
    });
    assert!(!moved);
    assert!(intact(), "the link's target is untouched");
    assert_eq!(std::fs::read_dir(dest_dir.path()).unwrap().count(), 0, "nothing left in the destination");
}

#[test]
fn a_hard_link_swapped_in_or_present_is_not_promoted() {
    let m = loaded(None);
    let (keep, intact) = precious(&m);
    crate::startup::ensure_transfer_dir();
    let transfer = m.dotdir().join("transfer");
    std::fs::write(transfer.join("a.png"), "a").unwrap();
    let target = keep.join("precious");
    let (moved, dest_dir) = promote_with_swap("a.png", move |dir, name| {
        dir.remove_entry(name).unwrap();
        std::fs::hard_link(&target, dir.join(name)).unwrap();
    });
    assert!(!moved);
    assert!(intact(), "the other name of the file stays");
    assert_eq!(std::fs::read_dir(dest_dir.path()).unwrap().count(), 0);
    // one that is a hard link from the start is refused the same way
    std::fs::hard_link(keep.join("precious"), transfer.join("b.png")).unwrap();
    let (moved, dest_dir) = promote_with_swap("b.png", |_, _| {});
    assert!(!moved && intact());
    assert_eq!(std::fs::read_dir(dest_dir.path()).unwrap().count(), 0);
}
