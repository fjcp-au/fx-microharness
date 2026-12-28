//! The shipped binaries: pure agent-core routers. Every session speaks the
//! JSONL protocol on stdio --- the core's one shape (the hello first, EOF on
//! stdin is the exit wherever it is). The parent-side fast exits (`-h`/`-V`,
//! a leading `--init`/`--set-title`, `--check`, `--export-env`) take the
//! same path. The terminal UI is its own program now: fx-microscope (MICS),
//! which spawns this binary with no flags and draws the wire.
fn main() {
    microharness_core::entry::main();
}
