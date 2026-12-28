//! The human's side of a session: the wire front end (the one session --- a
//! client on stdio draws), the REPL's slash commands and `$` escapes, and
//! the human gates (prompt, approval, ask-human).

pub use microharness_events::{events, gates, osc, shell_escape};
pub mod jsonl;
pub mod jsonl_mode;
pub mod slash_commands;
pub mod slash_completions;
pub mod viewer;

#[cfg(test)]
mod gates_tests;
