//! `/restart [reason]`: end the session cleanly and start it again on the
//! same conversation, to pick up a new release, a changed config or a
//! rebuilt tool. Under a harness that offers `restart-requested` the harness
//! relaunches (MICA says so and exits); anywhere else MICA re-executes
//! itself. A marker file in the conversation's directory carries what the
//! next process needs: when (the one-minute guard), why (the note for the
//! model, the echo for the human).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use serde_json::{json, Value};

use crate::conversation;
use crate::cores;
use crate::tools;
use microharness_events::events::{self, Event, Severity, Voice};
use microprotocol::ui_events::HARNESS_FEATURE_RESTART_REQUESTED;

/// the marker in the conversation's directory
pub const MARKER: &str = "restart.json";

/// a second restart this soon after the last is refused
pub const MIN_GAP_SECS: u64 = 60;

/// the option that carries a restart into the new process: one JSON object, `{"agent": STAMP, "harness": LINES,
/// "place_fd": N}` (the agent to open, the client's `harness` and `editors` lines, which the client sends once, at
/// the start, and the read end of the pipe the place is in: a place is never put on the command line or in the
/// environment, both readable by the user's other processes)
pub const FLAG: &str = "--restart-from";

/// what the previous process handed this one, taken at the very start (`take_handoff`), each part read once
#[derive(Default)]
struct Handoff {
    agent: Option<String>,
    harness: Option<String>,
    place_fd: Option<i32>,
}

static HANDOFF: Mutex<Handoff> = Mutex::new(Handoff { agent: None, harness: None, place_fd: None });

/// the launch handed this process a `harness` line (`take_handoff`): FXMacroscope launched it, at a restart or, from
/// maha-4, at every launch; known from the start, unlike a line that comes later on stdin
static LAUNCHED_UNDER_HARNESS: AtomicBool = AtomicBool::new(false);

/// the launch handed this process a `harness` line: FXMacroscope is its front end
pub fn launched_under_harness() -> bool {
    LAUNCHED_UNDER_HARNESS.load(Ordering::SeqCst)
}

fn handoff() -> std::sync::MutexGuard<'static, Handoff> {
    HANDOFF.lock().unwrap_or_else(|e| e.into_inner())
}

/// the place the previous process carried, read from its pipe at the very start (`take_carried_place`), until the
/// harness it came from has been restored
static CARRIED_PLACE: Mutex<Option<String>> = Mutex::new(None);

/// the line that starts the turn of an agent restarted in the middle of one, when MICA re-executes itself
/// (under a harness that relaunches, the harness sends its own)
pub const CARRY_ON: &str = "Carry on with what you were doing.";

/// a restart asked for, waiting for the prompt loop: the reason, and whether it came from inside a turn
static PENDING: Mutex<Option<(Option<String>, bool)>> = Mutex::new(None);

/// the commands a turn's tool calls queued are running now (`slash_commands::run_deferred`): a `/restart`
/// asked for meanwhile came from inside a turn
static IN_TURN: AtomicBool = AtomicBool::new(false);

pub fn reset() {
    *PENDING.lock().expect("restart lock") = None;
    IN_TURN.store(false, Ordering::SeqCst);
}

/// the turn's queued commands begin (`true`) or have run (`false`)
pub fn in_turn(on: bool) {
    IN_TURN.store(on, Ordering::SeqCst);
}

fn marker_path() -> PathBuf {
    conversation::current_path().join(MARKER)
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn read(path: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

fn write(path: &Path, marker: &Value) -> std::io::Result<()> {
    std::fs::write(path, marker.to_string())
}

/// seconds left of the guard, if the marker at `path` says a restart was
/// granted less than a minute before `now`
fn guard_left(path: &Path, now: u64) -> Option<u64> {
    let at = read(path)?.get("at")?.as_u64()?;
    (now >= at && now - at < MIN_GAP_SECS).then(|| MIN_GAP_SECS - (now - at))
}

/// `/restart [reason]` was typed (or queued by a tool call and is running as
/// the turn ends): refuse it within a minute of the last, else write the
/// marker and leave the restart for the prompt loop (`restarting`), which
/// runs after the turn's reply is written. While a shell the toolbox holds
/// runs a command (`agent-shells`), a queued one is refused (the agent's
/// sibling call may have started it since `agent-restart` was checked), and
/// a typed one goes ahead with a notice naming what it stops; the toolbox is
/// asked once either way
pub fn request(reason: &str) {
    let path = marker_path();
    if let Some(left) = guard_left(&path, now()) {
        notice(format!("[restart refused: the last one was less than a minute ago --- try again in {left}s]"), Severity::Warning);
        return;
    }
    let mid_turn = IN_TURN.load(Ordering::SeqCst);
    let stops = match tools::shells::held::restart_check(mid_turn) {
        Ok(stops) => stops,
        Err(refusal) => {
            notice(refusal, Severity::Warning);
            return;
        }
    };
    let reason = Some(reason.trim().to_string()).filter(|r| !r.is_empty());
    // `carried`: whether the carry-on turn is no longer owed (a restart from the prompt has none; a mid-turn
    // one is owed, unless a harness relaunches it, which sends its own)
    let marker = json!({"at": now(), "reason": reason, "announced": false, "noted": false, "mid_turn": mid_turn, "carried": !mid_turn});
    if let Err(e) = write(&path, &marker) {
        notice(format!("[ERROR: restart refused: the marker was not written: {}]", microprotocol_util::pyfmt::oserror(&e, None)), Severity::Error);
        return;
    }
    if let Some(stops) = stops {
        notice(stops, Severity::Warning);
    }
    *PENDING.lock().expect("restart lock") = Some((reason, mid_turn));
}

/// a restart is waiting
pub fn pending() -> bool {
    PENDING.lock().expect("restart lock").is_some()
}

/// the prompt loop's check: when a restart is waiting, save and let go of the
/// conversation, then either send `restart-requested` (the harness relaunches)
/// and give the exit code, or re-execute this program. None when nothing waits
pub fn restarting() -> Option<i32> {
    let (reason, mid_turn) = PENDING.lock().expect("restart lock").take()?;
    tools::set_slash_live(false);
    microharness_events::record::close();
    conversation::release_lock();
    if crate::ui::viewer::harness_offers(HARNESS_FEATURE_RESTART_REQUESTED) {
        mark(&marker_path(), "carried"); // the harness sends the carry-on, so the new process does not
        events::emit(Event::RestartRequested { reason, mid_turn });
        return Some(0);
    }
    let stamp = conversation::file_name(&conversation::current_path());
    cores::stop();
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let e = reexec(&argv, &stamp);
    notice(format!("[ERROR: restart failed: {e}]"), Severity::Error);
    Some(1)
}

/// the arguments of the new process: the launch's, less what would not mean
/// the same twice (a scratch microspace is made once; the working directory
/// is the conversation's by now; the flags that start an agent for another one, which the restart resumes: its
/// name, pins, starter and role are in its meta.json)
pub fn argv_for_restart(argv: &[String]) -> Vec<String> {
    const STARTING: [&str; 6] = ["--name", "--pin-provider", "--pin-model", "--tier", "--starter", "--role"];
    let mut out = Vec::new();
    let mut skip_value = false;
    let mut options = true;
    for a in argv {
        if std::mem::take(&mut skip_value) {
            continue;
        }
        if !options || a == "--" {
            // after `--`, every argument is a positional, kept as it is
            options = false;
            out.push(a.clone());
        } else if a == "--cwd" || a == "--home" || a == FLAG || STARTING.contains(&a.as_str()) {
            skip_value = true;
        } else if a == microprotocol::scratch::FLAG || a.starts_with("--cwd=") || a.starts_with("--home=") || a.starts_with("--scratch=")
            || a.strip_prefix(FLAG).is_some_and(|rest| rest.starts_with('='))
            || STARTING.iter().any(|f| a.strip_prefix(f).is_some_and(|rest| rest.starts_with('='))) {
            // dropped
        } else {
            out.push(a.clone());
        }
    }
    out
}

/// the new process's arguments: [`FLAG`] first (so that no `--` among the launch's arguments makes it a
/// positional), then the launch's, less what would not mean the same twice
pub fn restart_argv(argv: &[String], stamp: &str, harness: Option<&str>, place_fd: Option<i32>) -> Vec<String> {
    let mut from = serde_json::Map::new();
    from.insert("agent".into(), json!(stamp));
    if let Some(harness) = harness {
        from.insert("harness".into(), json!(harness));
    }
    if let Some(fd) = place_fd {
        from.insert("place_fd".into(), json!(fd));
    }
    std::iter::once(format!("{FLAG}={}", Value::Object(from))).chain(argv_for_restart(argv)).collect()
}

/// `argv` less [`FLAG`] and its value, which is held for `take_carried_place`, `restore_harness` and
/// `convo_override`; with no [`FLAG`], nothing is held. Called first thing in `run_main`.
/// The carried `harness` line's `fenced_links` are taken now, before the config loads, so that the walk follows the
/// path-only entries they name from the start (a later `harness` line still replaces them).
/// An error is a value that is missing or not a JSON object
pub fn take_handoff(argv: &[String]) -> Result<Vec<String>, String> {
    let mut rest = Vec::with_capacity(argv.len());
    let mut given = None;
    let mut options = true;
    let mut i = 0;
    while i < argv.len() {
        let a = &argv[i];
        if options && a == "--" {
            options = false;
        } else if options && a == FLAG {
            i += 1;
            given = Some(argv.get(i).cloned().ok_or_else(|| format!("argument {FLAG}: expected one argument"))?);
            i += 1;
            continue;
        } else if let Some(value) = a.strip_prefix(FLAG).and_then(|rest| rest.strip_prefix('=')).filter(|_| options) {
            given = Some(value.to_string());
            i += 1;
            continue;
        }
        rest.push(a.clone());
        i += 1;
    }
    let mut held = handoff();
    *held = match given {
        Some(text) => {
            let from = serde_json::from_str::<Value>(&text).ok().filter(Value::is_object)
                .ok_or_else(|| format!("argument {FLAG}: expected a JSON object"))?;
            let text_of = |key: &str| from.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
            Handoff { agent: text_of("agent"), harness: text_of("harness"),
                      place_fd: from.get("place_fd").and_then(Value::as_i64).and_then(|n| i32::try_from(n).ok()) }
        }
        None => Handoff::default(),
    };
    LAUNCHED_UNDER_HARNESS.store(held.harness.is_some(), Ordering::SeqCst);
    if let Some(fenced) = held.harness.as_deref().and_then(crate::ui::viewer::carried_fenced_links) {
        microharness_config::config::links::remember_fenced(&fenced);
    }
    Ok(rest)
}

/// replace this process with a new MICA on the agent `stamp` names (a restart, or a switch with no container to take
/// it); the error when the exec failed. The place goes in a pipe; the `switch-requested` variable, cleared at this
/// one's start, is given again
#[cfg(not(test))]
pub(crate) fn reexec(argv: &[String], stamp: &str) -> std::io::Error {
    use std::os::unix::process::CommandExt;
    let program = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("fx-microharness"));
    let mut command = std::process::Command::new(program);
    let mut place_fd = None;
    if let Some(place) = crate::place::carry() {
        if let Ok(fd) = place_pipe(&place.to_string()) {
            // SAFETY: the closure runs just before the exec and only calls fcntl(2), which is async-signal-safe; it
            // clears close-on-exec on the read end alone, so that no child another thread spawns meanwhile inherits it
            unsafe {
                command.pre_exec(move || {
                    let flags = libc::fcntl(fd, libc::F_GETFD);
                    if flags < 0 || libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
            place_fd = Some(fd);
        }
    }
    if let Some((key, value)) = crate::switch::env_for_child() {
        command.env(key, value);
    }
    // the shell link, held close-on-exec (`shell_link`): the new MICA takes it again, named as it came
    if let (Some(fd), Some((key, value))) = (crate::shell_link::held(), crate::shell_link::carry()) {
        command.env(key, value);
        // SAFETY: the closure only calls fcntl(2), which is async-signal-safe
        unsafe { command.pre_exec(move || crate::shell_link::keep_across_exec(fd)) };
    }
    command.args(restart_argv(argv, stamp, crate::ui::viewer::carry().as_deref(), place_fd));
    let error = command.exec();
    // the exec failed: `pre_exec` ran in this process, so the shell link is marked close-on-exec again
    if let Some(fd) = crate::shell_link::held() {
        crate::shell_link::close_on_exec(fd);
    }
    if let Some(fd) = place_fd {
        // SAFETY: the exec failed, so nothing else holds the read end made above
        unsafe { libc::close(fd) };
    }
    error
}

/// a pipe holding `text`, close-on-exec at both ends (`reexec` clears it on the read end just before its exec); the
/// write end is closed, and the read end's fd number returned
pub(crate) fn place_pipe(text: &str) -> std::io::Result<i32> {
    use std::io::Write;
    use std::os::unix::io::FromRawFd;
    let mut fds = [0i32; 2];
    // SAFETY: `fds` has room for the two descriptors pipe(2) fills in
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    for fd in fds {
        // SAFETY: both descriptors were just made here; a failure leaves one without the flag, and is an error
        let set = unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
        if set < 0 {
            let error = std::io::Error::last_os_error();
            // SAFETY: both were just made here and nothing else owns them
            unsafe {
                libc::close(fds[0]);
                libc::close(fds[1]);
            }
            return Err(error);
        }
    }
    // SAFETY: fds[1] was just made here and nothing else owns it
    let mut writer = unsafe { std::fs::File::from_raw_fd(fds[1]) };
    let written = writer.write_all(text.as_bytes());
    drop(writer);
    if let Err(e) = written {
        // SAFETY: fds[0] was just made here and nothing else owns it
        drop(unsafe { std::fs::File::from_raw_fd(fds[0]) });
        return Err(e);
    }
    Ok(fds[0])
}

/// the place the previous process left in a pipe, read and the pipe closed: called in `run_main` just after
/// `take_handoff`, before anything is spawned, so no child inherits the descriptor. Held until `restore_harness`; a
/// number that does not name an open pipe is ignored
pub fn take_carried_place() {
    use std::io::Read;
    use std::os::unix::io::FromRawFd;
    let Some(fd) = handoff().place_fd.take().filter(|fd| *fd > 2) else { return };
    // SAFETY: an all-zero stat is a valid buffer for fstat to fill in
    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: fstat only reads `fd` and writes `stat`; a bad descriptor gives an error
    if unsafe { libc::fstat(fd, &mut stat) } != 0 || (stat.st_mode & libc::S_IFMT) != libc::S_IFIFO {
        return;
    }
    // SAFETY: the previous process left this pipe open for us alone (it is a pipe, checked above), and the file closes it
    let mut pipe = unsafe { std::fs::File::from_raw_fd(fd) };
    let mut text = String::new();
    if pipe.read_to_string(&mut text).is_ok() && !text.is_empty() {
        *CARRIED_PLACE.lock().unwrap_or_else(|e| e.into_inner()) = Some(text);
    }
}

/// under test: nothing is executed; the arguments of each exec it would run are kept
#[cfg(test)]
pub(crate) static REEXEC_SEEN: Mutex<Vec<Vec<String>>> = Mutex::new(Vec::new());

#[cfg(test)]
pub(crate) fn reexec(argv: &[String], stamp: &str) -> std::io::Error {
    REEXEC_SEEN.lock().expect("reexec lock").push(restart_argv(argv, stamp, crate::ui::viewer::carry().as_deref(), None));
    std::io::Error::other("not executed under test")
}

/// the client's `harness` and `editors` lines the previous process heard,
/// heard again, once
pub fn restore_harness() {
    let carried = handoff().harness.take();
    if let Some(carried) = carried {
        crate::ui::viewer::restore(&carried);
    }
    // after the harness, so that it offers `place` again
    let place = CARRIED_PLACE.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(place) = place.and_then(|text| serde_json::from_str::<Value>(&text).ok()) {
        crate::place::restore(&place);
    }
}

/// the agent the previous process asked this one to open, once
pub fn convo_override() -> Option<String> {
    handoff().agent.take()
}

fn mark(path: &Path, field: &str) -> Option<Value> {
    let mut marker = read(path)?;
    if marker.get(field)?.as_bool() != Some(false) {
        return None;
    }
    marker[field] = json!(true);
    write(path, &marker).ok()?;
    Some(marker)
}

fn why(marker: &Value) -> String {
    marker.get("reason").and_then(Value::as_str).map(|r| format!(": {r}")).unwrap_or_default()
}

/// at the start of a session on a conversation that was just restarted: the
/// echo to the human, naming the version and provider it came back on
pub fn announce(session_line: &str) {
    if let Some(marker) = mark(&marker_path(), "announced") {
        let at = marker.get("at").and_then(Value::as_u64).unwrap_or(0);
        if now().saturating_sub(at) < 300 {
            notice(format!("[restarted{} --- {}]", why(&marker), session_line.trim_matches(['[', ']'])), Severity::Info);
        }
    }
}

/// the conversation at `dir` was just restarted and its model has not been told yet (the marker is
/// recent and not yet noted): the record's open tail is the restart's, and the restart note speaks for it.
/// A known gap, accepted as rare: a restart that is itself killed before its first turn, and the
/// conversation reopened within the 300 s, is taken for a restart again, so no cut-off note is written
pub fn restarted_in(dir: &Path) -> bool {
    let Some(marker) = read(&dir.join(MARKER)) else { return false };
    let at = marker.get("at").and_then(Value::as_u64).unwrap_or(0);
    marker.get("noted").and_then(Value::as_bool) == Some(false) && now().saturating_sub(at) < 300
}

/// the first turn of a process MICA re-executed in the middle of a turn (the model's own `/restart`): the
/// line that starts it, once, with the harness as its origin, so the agent carries on instead of coming back
/// idle. None after a restart from the prompt, one a harness relaunched (it sends its own), or one already
/// carried on
pub fn take_carry_on() -> Option<String> {
    let path = marker_path();
    let marker = read(&path)?;
    let at = marker.get("at").and_then(Value::as_u64).unwrap_or(0);
    let owed = marker.get("mid_turn").and_then(Value::as_bool) == Some(true) && marker.get("noted").and_then(Value::as_bool) == Some(false)
        && now().saturating_sub(at) < 300;
    (owed && mark(&path, "carried").is_some()).then(|| CARRY_ON.to_string())
}

/// the note for the model, once: the next turn says the harness restarted and
/// why
pub fn take_note() -> Option<String> {
    let marker = mark(&marker_path(), "noted")?;
    let mid_turn = marker.get("mid_turn").and_then(Value::as_bool) == Some(true);
    Some(match mid_turn {
        true => format!("[restart: the harness restarted on this conversation at your request{}, while you were working]", why(&marker)),
        false => format!("[restart: the harness restarted on this conversation at your request or the human's{}]", why(&marker)),
    })
}

fn notice(text: String, severity: Severity) {
    events::emit(Event::Notice { text, voice: Voice::Harness, blank_after: false, separate: true, severity });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_new_process_drops_a_scratch_and_a_cwd_and_keeps_the_rest() {
        assert_eq!(argv_for_restart(&strings(&["-p", "x", "--scratch", "--cwd", "docs", "name"])), strings(&["-p", "x", "name"]));
        assert_eq!(argv_for_restart(&strings(&["--scratch=a", "--cwd=docs", "--anonymous"])), strings(&["--anonymous"]));
        // --home is where a new agent's package is made: a restart resumes the agent, which keeps its own
        assert_eq!(argv_for_restart(&strings(&["--home", "docs", "--home=x", "--anonymous"])), strings(&["--anonymous"]));
    }

    #[test]
    fn the_new_process_drops_the_flags_that_start_an_agent() {
        assert_eq!(argv_for_restart(&strings(&["--name", "Rev 1", "--pin-provider", "glm", "--pin-model=big", "--starter", "arch/20261119-1",
                                               "--role=review", "-p", "x", "-"])), strings(&["-p", "x", "-"]));
        assert_eq!(argv_for_restart(&strings(&["--name=a", "--anonymous"])), strings(&["--anonymous"]));
        assert_eq!(argv_for_restart(&strings(&["--tier", "large", "--tier=small", "-"])), strings(&["-"]));
    }

    /// the harness and place held, under one lock
    fn held() -> (Option<String>, Option<i32>) {
        let h = handoff();
        (h.harness.clone(), h.place_fd)
    }

    #[test]
    fn the_new_process_drops_an_old_handoff_and_takes_its_own_first() {
        assert_eq!(argv_for_restart(&strings(&["--restart-from", "{}", "--restart-from={}", "-p", "x"])), strings(&["-p", "x"]));
        let argv = restart_argv(&strings(&["--restart-from={}", "--", "--name"]), "20261129-235500", Some("lines"), Some(7));
        assert_eq!(argv[1..], strings(&["--", "--name"]), "first, so that a `--` cannot make it a positional");
        let from: Value = serde_json::from_str(argv[0].strip_prefix("--restart-from=").unwrap()).unwrap();
        assert_eq!(from, json!({"agent": "20261129-235500", "harness": "lines", "place_fd": 7}));
        assert_eq!(restart_argv(&[], "s", None, None), strings(&[r#"--restart-from={"agent":"s"}"#]));
    }

    #[test]
    fn the_handoff_is_taken_off_the_arguments_in_either_form_and_read_once() {
        let _serial = microprotocol_testkit::serial();
        let rest = take_handoff(&strings(&["-p", "x", "--restart-from", r#"{"agent":"a1","harness":"h","place_fd":9}"#, "name"])).unwrap();
        assert_eq!(rest, strings(&["-p", "x", "name"]));
        assert_eq!(held(), (Some("h".into()), Some(9)));
        assert_eq!(convo_override().as_deref(), Some("a1"));
        assert_eq!(convo_override(), None, "once");
        assert_eq!(take_handoff(&strings(&[r#"--restart-from={"agent":"a2"}"#])).unwrap(), Vec::<String>::new());
        assert_eq!(convo_override().as_deref(), Some("a2"));
        // after `--`, it is a positional like any other
        assert_eq!(take_handoff(&strings(&["--", "--restart-from={}"])).unwrap(), strings(&["--", "--restart-from={}"]));
        assert_eq!(convo_override(), None);
        // a value missing, or not a JSON object, is a usage error
        for bad in [&["--restart-from"][..], &["--restart-from=not json"], &["--restart-from", "[1]"]] {
            assert!(take_handoff(&strings(bad)).unwrap_err().starts_with("argument --restart-from: expected"), "{bad:?}");
        }
    }

    #[test]
    fn a_launch_that_carries_a_harness_line_is_under_fxmacroscope_and_its_fenced_set_is_read_at_once() {
        let _serial = microprotocol_testkit::serial();
        let carried = json!({"harness": {"type": "harness", "features": [], "version": "t", "fenced_links": ["/a/rules/"]},
                             "editors": []}).to_string();
        assert_eq!(crate::ui::viewer::carried_fenced_links(&carried), Some(vec!["/a/rules/".to_string()]));
        assert_eq!(crate::ui::viewer::carried_fenced_links("h"), None, "no harness line: nothing read");
        take_handoff(&[format!("--restart-from={}", json!({"harness": carried}))]).unwrap();
        assert!(launched_under_harness());
        assert_eq!(convo_override(), None, "a launch's handoff names no agent");
        take_handoff(&[]).unwrap();
        assert!(!launched_under_harness(), "a launch with no handoff runs alone");
        microharness_config::config::links::remember_fenced(&[]);
    }

    #[test]
    fn the_old_restart_variables_are_no_longer_read() {
        let _serial = microprotocol_testkit::serial();
        std::env::set_var("MICA_RESTART_AGENT", "old");
        std::env::set_var("MICA_RESTART_HARNESS", "h");
        take_handoff(&[]).unwrap();
        std::env::remove_var("MICA_RESTART_AGENT");
        std::env::remove_var("MICA_RESTART_HARNESS");
        assert_eq!(held(), (None, None));
        assert_eq!(convo_override(), None);
    }

    #[test]
    fn the_guard_counts_a_minute_from_the_marker() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(MARKER);
        assert_eq!(guard_left(&path, 1000), None);
        write(&path, &json!({"at": 1000})).unwrap();
        assert_eq!(guard_left(&path, 1010), Some(50));
        assert_eq!(guard_left(&path, 1060), None);
        assert_eq!(guard_left(&path, 900), None);
    }

    #[test]
    fn a_marker_flag_flips_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(MARKER);
        write(&path, &json!({"at": 5, "reason": "new build", "noted": false})).unwrap();
        let marker = mark(&path, "noted").unwrap();
        assert_eq!(why(&marker), ": new build");
        assert!(mark(&path, "noted").is_none());
        assert!(mark(&path, "absent").is_none());
        assert_eq!(why(&json!({"reason": null})), "");
    }
}
