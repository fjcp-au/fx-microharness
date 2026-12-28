//! The microspace-freeze leaf; the prompt/tab-title token rendering lives in
//! fx-microscope's terminal.rs (the render is the client's).

#[test]
fn test_microspace_root_unfrozen_asserts_loudly() {
    // nothing in this test binary freezes the root in-process (the session
    // test runs the harness as a child), so the leaf is still unfrozen here:
    // reading it fails loudly rather than silently re-deriving it from the cwd
    assert!(!microprotocol_util::microspace_frozen());
    let panic = std::panic::catch_unwind(microprotocol_util::microspace_root).unwrap_err();
    let message = panic.downcast_ref::<String>().cloned().or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string()));
    assert!(message.unwrap_or_default().contains("not frozen"));
}
