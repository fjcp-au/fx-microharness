//! The agent's shells held by its own toolbox (`agent-shells`, arch's item 122005; fx-microprotocol's
//! docs/agent-shells.md): the shell tools go to the toolbox as `exec`s (the harness's `shell-run` lines are gone,
//! item 105914).
//!
//! - **When:** the harness offers `agent-shells`, the shell link is there, and the toolbox speaks control protocol 11
//!   or later (`toolhost::holds_shells`)
//! - **miha keeps the gate:** the checks, the banner, the narration and the approval come first, in `super::run`;
//!   the exec goes ungated after them
//! - **The toolbox shapes the result:** the bare output (its filter, head and tail applied), then a last line
//!   `exit status N` when N is not 0, or `still running in shell ...` / `still queued in shell ...`; no rows and no
//!   `--- output ---` line (`exit_status`, `still_going`); miha takes the reply's `cwd` as for any run-shell
//! - **⌃C** cancels the wait (`exec_cancel`); the toolbox answers aborted
//! - **A crash loses them:** the toolbox's shells end with it, and the next turn context says so, once
//! - **A clean stop says what it stopped:** the toolbox writes `stopped.json` in the agent's package; the next turn
//!   context reads it into a `[shells stopped by the restart: ...]` line and deletes it, so the line comes once
//! - **The agent's own restart waits for its commands:** `agent-restart`, and the restart it queued, are refused while
//!   a shell without `resume` runs one (the toolbox's `busy_shells` answer); the user's typed `/restart` goes ahead, with
//!   a notice naming the commands it stops; a `resume` shell is rerun at the next start

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use microprotocol::shell_link::{BusyShell, StoppedFile, StoppedShell, STOPPED_FILE};
use serde_json::{json, Map, Value};

use super::{RunOptions, ANSWER_MARGIN};
use crate::tools::ToolResult;

/// the turn-context line after the toolbox ended unexpectedly while it held the agent's shells
pub const LOST_LINE: &str = "[shells lost: the toolbox stopped unexpectedly]";

/// the toolbox ended unexpectedly while it held the shells, and no turn has said so yet
static LOST: AtomicBool = AtomicBool::new(false);

/// tests: a toolbox holds the shells, without a toolhost: the execs go one-shot to `tools::tests::ctx`'s fake toolbox
#[cfg(test)]
pub(crate) static HOLDING: AtomicBool = AtomicBool::new(false);

/// whether the toolbox holds the agent's shells now
pub fn on() -> bool {
    #[cfg(test)]
    if HOLDING.load(Ordering::SeqCst) {
        return true;
    }
    crate::cores::toolhost::holds_shells()
}

/// the toolbox that held the shells ended unexpectedly: the next turn says so
pub fn lost() {
    LOST.store(true, Ordering::SeqCst);
}

/// the `[shells lost: ...]` line for the turn starting now, taken: None when nothing was lost
pub fn lost_line() -> Option<String> {
    LOST.swap(false, Ordering::SeqCst).then(|| LOST_LINE.to_string())
}

/// how the `[shells stopped by the restart: ...]` line starts
pub const STOPPED_PREFIX: &str = "[shells stopped by the restart: ";

/// the `[shells stopped by the restart: ...]` line for the turn starting now, taken from `stopped.json` in the
/// agent's package: None when there is none (an agent of the old store has no package)
pub fn stopped_line() -> Option<String> {
    let path = crate::conversation::current_path();
    stopped_line_in(crate::conversation::names::package_of(&path)?)
}

/// `stopped_line` for the package `package`: the file is deleted once read, a broken one too, so the line comes once
fn stopped_line_in(package: &Path) -> Option<String> {
    let path = package.join(STOPPED_FILE);
    let text = std::fs::read_to_string(&path).ok()?;
    let _ = std::fs::remove_file(&path);
    stopped_note(&serde_json::from_str::<StoppedFile>(&text).ok()?.shells)
}

/// the line naming each stopped command by its shell's label, in the toolbox's order; None for none
fn stopped_note(shells: &[StoppedShell]) -> Option<String> {
    let each: Vec<String> = shells.iter().map(|s| format!("{} ({})", s.label, s.command.replace('\n', " "))).collect();
    (!each.is_empty()).then(|| format!("{STOPPED_PREFIX}{}]", each.join("; ")))
}

/// the shells that run a command, by the names a call reaches them by, sorted: None when the toolbox holds no shells
/// or gave no answer in time (end-agent's check)
pub fn busy_names() -> Option<Vec<String>> {
    if !on() {
        return None;
    }
    let mut names: Vec<String> = crate::cores::toolhost::busy_shells()?.iter().map(|s| super::shown(&s.shell, s.label.as_deref())).collect();
    names.sort();
    Some(names)
}

/// the agent's own restart against the shells' commands, the toolbox asked once: a restart a tool asked for is
/// refused (the Err) while a shell without `resume` runs a command; one the user typed goes ahead, with the notice naming
/// what it stops (`Ok(Some)`). `Ok(None)` when nothing it would end runs, the toolbox holds no shells, or it gave no
/// answer in time (a restart is never trapped by a toolbox that can't answer)
pub fn restart_check(by_tool: bool) -> Result<Option<String>, String> {
    if !on() {
        return Ok(None);
    }
    match crate::cores::toolhost::busy_shells() {
        Some(busy) => check(&busy, by_tool),
        None => Ok(None),
    }
}

/// `restart_check` for these busy shells, naming each shell and its command; a `resume` shell doesn't count
fn check(busy: &[BusyShell], by_tool: bool) -> Result<Option<String>, String> {
    let each: Vec<String> = busy.iter().filter(|s| !s.resume)
        .map(|s| format!("`{}` (`{}`)", super::shown(&s.shell, s.label.as_deref()), s.command)).collect();
    match (each.is_empty(), by_tool) {
        (true, _) => Ok(None),
        (false, true) => Err(format!("[restart refused: a command still runs in {} --- `shell-wait` for it or \
                                      `shell-interrupt` it first]", each.join(", "))),
        (false, false) => Ok(Some(format!("[restarting: it stops what still runs in {}]", each.join(", ")))),
    }
}

/// the arguments of a `run-shell` exec: the call's own, after miha's checks. `shell` only for a sandboxed call (the
/// toolbox picks the unsandboxed shell by `sandboxed`), as its id (`id_of`: a shown name resolved); `whole` when the result must not be cut (a direct call: its card caps it)
pub(super) fn run_args(command: &str, shell: Option<&str>, label: Option<&str>, timeout: u64, options: &RunOptions,
                       whole: bool) -> Map<String, Value> {
    let mut args = Map::new();
    args.insert("command".into(), json!(command));
    args.insert("timeout".into(), json!(timeout));
    let given = [("shell", shell), ("name", label), ("filter", options.filter.as_deref())];
    args.extend(given.into_iter().filter_map(|(k, v)| v.map(|v| (k.to_string(), json!(v)))));
    args.extend([("head", options.head), ("tail", options.tail)].into_iter().filter_map(|(k, v)| v.map(|v| (k.to_string(), json!(v)))));
    if options.resume {
        args.insert("resume".into(), json!(true));
    }
    if whole {
        args.insert("whole".into(), json!(true));
    }
    args
}

/// `run-shell` on the toolbox's shells: the gate is behind it already
pub(super) fn run(args: &Map<String, Value>, timeout: u64, sandboxed: bool) -> ToolResult {
    exec("run-shell", args, sandboxed, timeout)
}

/// `shell-wait` on the toolbox's shells; `shell` is an id (`id_of`), `!` included
pub(super) fn wait(shell: &str, timeout: u64) -> ToolResult {
    let args = json!({"shell": shell, "timeout": timeout});
    exec("shell-wait", args.as_object().expect("an object"), true, timeout)
}

/// `shell-interrupt` on the toolbox's shells, `shell` an id: no `timeout`, the toolbox's own wait
pub(super) fn interrupt(shell: &str, timeout: Option<u64>) -> ToolResult {
    let mut args = Map::new();
    args.insert("shell".into(), json!(shell));
    args.extend(timeout.map(|t| ("timeout".to_string(), json!(t))));
    let budget = timeout.unwrap_or(microprotocol::shell::INTERRUPT_WAIT_SECS);
    exec("shell-interrupt", &args, true, budget)
}

/// one exec, waited for `timeout` and the margin: the toolbox answers at the timeout itself, with the output so far
fn exec(tool: &str, args: &Map<String, Value>, sandboxed: bool, timeout: u64) -> ToolResult {
    crate::tools::spawn_executor(tool, args, sandboxed, Some(false), timeout + ANSWER_MARGIN.as_secs())
}

/// the toolbox's note after the status, when a `resume` could not be kept (fx-microtoolbox `serve.rs`)
const RESUME_NOTE_START: &str = "not kept to resume: ";

/// the last line of the toolbox's reply, past its `resume` note and the lines miha adds after it: a `$/` hint, the
/// working-directory line or a `cd` refusal
fn last_line(text: &str) -> Option<&str> {
    text.lines().rev().find(|l| {
        !(l.starts_with(crate::tools::DOLLAR_SLASH_HINT_START) || l.starts_with("working directory is now ")
          || l.starts_with(RESUME_NOTE_START) || crate::workdir::is_cd_refusal(l))
    })
}

/// the exit status a held shell's reply ends with: the toolbox adds the line `exit status N` only when N is not 0
pub fn exit_status(text: &str) -> Option<i64> {
    last_line(text)?.strip_prefix("exit status ")?.trim().parse().ok()
}

/// whether a held shell's reply ends `still running in shell ...` or `still queued in shell ...`: the command goes
/// on, and the output is only what came so far
pub fn still_going(text: &str) -> bool {
    last_line(text).is_some_and(|l| l.starts_with("still running in shell ") || l.starts_with("still queued in shell "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_replys_last_line_says_how_the_command_ended() {
        assert_eq!(exit_status("boom\nexit status 2\n"), Some(2));
        assert_eq!(exit_status("boom\nexit status 1\nworking directory is now $/a/"), Some(1));
        assert_eq!(exit_status("boom\nexit status 4\nnot kept to resume: the store is gone"), Some(4));
        assert_eq!(exit_status("ok\n"), None);
        // the command's own line, not the last, never counts
        assert_eq!(exit_status("exit status 3\nmore"), None);
        assert!(still_going("so far\nstill running in shell 1: shell-wait on it to collect the rest"));
        assert!(still_going("still queued in shell build: shell-wait on it to collect the rest\n"));
        assert!(!still_going("done\n"));
    }

    #[test]
    fn the_lost_line_comes_once() {
        assert_eq!(lost_line(), None);
        lost();
        assert_eq!(lost_line().as_deref(), Some(LOST_LINE));
        assert_eq!(lost_line(), None);
    }

    #[test]
    fn run_args_carry_only_what_was_given() {
        let plain = run_args("ls", None, None, 60, &RunOptions::default(), false);
        assert_eq!(Value::Object(plain), json!({"command": "ls", "timeout": 60}));
        let options = RunOptions { filter: Some("^x".into()), head: Some(3), tail: None, resume: true };
        let full = run_args("ls", Some("2"), Some("dev-server"), 5, &options, true);
        assert_eq!(Value::Object(full), json!({"command": "ls", "timeout": 5, "shell": "2", "name": "dev-server",
                                              "filter": "^x", "head": 3, "resume": true, "whole": true}));
    }

    #[test]
    fn without_a_toolbox_nothing_is_held() {
        assert!(!on());
        assert_eq!(busy_names(), None);
        assert_eq!(restart_check(true), Ok(None));
    }

    #[test]
    fn the_stopped_line_names_each_command_and_comes_once() {
        let dir = tempfile::tempdir().unwrap();
        let file = json!({"version": 1, "shells": [{"label": "dev-server", "command": "npm run\ndev"},
                                                 {"label": "sandboxed-2", "command": "cargo build"}]});
        std::fs::write(dir.path().join(STOPPED_FILE), file.to_string()).unwrap();
        assert_eq!(stopped_line_in(dir.path()).as_deref(),
                   Some("[shells stopped by the restart: dev-server (npm run dev); sandboxed-2 (cargo build)]"));
        assert!(!dir.path().join(STOPPED_FILE).exists(), "deleted once read");
        assert_eq!(stopped_line_in(dir.path()), None);
    }

    #[test]
    fn an_empty_or_broken_stopped_file_says_nothing_and_goes() {
        let dir = tempfile::tempdir().unwrap();
        for text in [r#"{"version": 1, "shells": []}"#, "not json"] {
            std::fs::write(dir.path().join(STOPPED_FILE), text).unwrap();
            assert_eq!(stopped_line_in(dir.path()), None, "{text}");
            assert!(!dir.path().join(STOPPED_FILE).exists(), "{text}");
        }
    }

    #[test]
    fn a_tool_s_restart_waits_only_for_a_shell_without_resume_and_a_typed_one_names_what_it_stops() {
        let busy = |shell: &str, label: Option<&str>, command: &str, resume: bool| BusyShell {
            shell: shell.into(), label: label.map(Into::into), command: command.into(), resume,
        };
        for by_tool in [true, false] {
            assert_eq!(check(&[], by_tool), Ok(None));
            assert_eq!(check(&[busy("1", Some("dev-server"), "npm run dev", true)], by_tool), Ok(None), "a resume shell is rerun");
        }
        let shells = [busy("1", Some("dev-server"), "npm run dev", true), busy("2", None, "cargo test", false),
                      busy("3", Some("build"), "make", false)];
        assert_eq!(check(&shells, true), Err("[restart refused: a command still runs in `sandboxed-2` (`cargo test`), \
                                             `build` (`make`) --- `shell-wait` for it or `shell-interrupt` it first]".into()));
        assert_eq!(check(&shells, false),
                   Ok(Some("[restarting: it stops what still runs in `sandboxed-2` (`cargo test`), `build` (`make`)]".into())));
    }
}
