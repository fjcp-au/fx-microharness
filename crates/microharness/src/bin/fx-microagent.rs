//! fx-microagent: the harness under its earlier name, the same entry as
//! fx-microharness with every flag. Kept because callers outside the suite
//! still use it, such as direnv `.envrc` files running `fx-microagent --export-env`.
fn main() {
    microharness_core::entry::main();
}
