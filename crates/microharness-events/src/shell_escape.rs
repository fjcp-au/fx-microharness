//! The human's `$` and `$$` prompt escapes, core-side. The front end runs
//! them (fx-microscope in its own zsh, fx-macroscope locally or over ssh):
//! they cross as the `shell` gate, and the core only logs them and files a
//! `$$` transcript into the conversation. The core never runs one itself ---
//! every process it starts goes through the toolbox.

/// a bare `$` or `$$`
pub const USAGE: &str = "[usage: $command runs it in zsh; $$command also adds it and its output to the conversation]";

/// a front end that answered the `shell` gate with `eof`: it cannot run the
/// line, and the core will not
pub const CANNOT_RUN: &str = "[this front end can't run $ lines --- nothing ran]";
