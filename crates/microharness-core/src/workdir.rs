//! The conversation's working directory, harness-side. It lives in the current
//! conversation's `meta.json`, so a restart, a resume and a switch all keep
//! it; it rides every toolbox request as `cwd`, run-shell's reply moves it,
//! and the AI (each result's `cwd:` row, a line on a change, a line on every
//! turn) and the front ends (`cwd-changed`) are told it.
//! `microprotocol_util::workdir` owns the form (fx-microprotocol's
//! docs/working-directory.md).

use std::path::{Path, PathBuf};

use microprotocol_util::clock::{days_from_civil, LocalTime};
use microprotocol_util::{locations, workdir};
use serde_json::{Map, Value};

use crate::conversation::{self, meta::Meta};
use microharness_events::events::{self, Event};

/// the current conversation's working directory, as stored: where the tools
/// run (every request carries it as `cwd`)
pub fn current() -> String {
    workdir::or_root(Meta::read(&conversation::current_path()).cwd.as_deref())
}

/// tell the front ends the current conversation's directory, and its home
pub fn announce() {
    events::emit(Event::CwdChanged { cwd: current(), home: home() });
}

/// the agent's home, in `workdir`'s form (docs/agent-home.md): the folder that owns its package (its folder, or the one above an `agents/` folder). An agent that is no
/// package (one of an anonymous folder, or of the old store) has a file agent's file's directory, otherwise the microspace
/// root. It may be a directory that is gone: see `home_missing`
pub fn home() -> String {
    package_folder().and_then(|folder| under_root(&folder)).or_else(crate::file_mode::default_home).unwrap_or_else(|| workdir::ROOT.into())
}

/// the folder that owns the current agent's package (`package_owner`): None for an agent that is no package
fn package_folder() -> Option<PathBuf> {
    let path = conversation::current_path();
    let package = microharness_convos::names::package_of(&path)?;
    Some(microprotocol_util::locations::package_owner(&package).to_path_buf())
}

/// on start (and so on every resume): the agent's working directory, and its shells', is its home, whatever the
/// conversation left; the root when the home is gone. The human's `--cwd` outranks it
pub fn start_at_home(launch_cwd: bool) {
    if !launch_cwd {
        store(&landing());
    }
}

/// `MICA_HOME`: the home as an absolute path in a command's environment, beside `MICA_AGENT`
pub const HOME_ENV_VAR: &str = "MICA_HOME";

/// the home as an absolute path (the microspace root when the home is gone, where its shells run)
pub fn home_path() -> PathBuf {
    workdir::resolve(&PathBuf::from(locations::microspace_root()), &landing())
}

/// whether the home is a directory that is no longer there
pub fn home_missing() -> bool {
    !workdir::resolve(&PathBuf::from(locations::microspace_root()), &home()).is_dir()
}

/// where a turn ends and a start begins: the home, or the root when the home is gone, is reached through a link the
/// walk refuses (a swap of the package's folder for a link), or is no longer inside the microspace
fn landing() -> String {
    let home = home();
    let real = microharness_convos::confined::real_path(&workdir::resolve(&PathBuf::from(locations::microspace_root()), &home));
    if real.is_ok_and(|real| real.is_dir() && under_root(&real).is_some()) {
        home
    } else {
        workdir::ROOT.into()
    }
}

/// the directory the last turn-end return came from, said once on the next turn's context line
static BACK_FROM: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// the working directory as the turn in progress began, so that `return_home` undoes only what the turn did
static TURN_START: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// a turn begins: note the working directory (a directory the human moved to between turns is not the turn's doing)
pub fn turn_started() {
    *TURN_START.lock().unwrap_or_else(|e| e.into_inner()) = Some(current());
}

/// as a turn ends, however it ends: when the turn moved the working directory, it goes home (`[harness] return-home`),
/// and the next turn's context says where it came back from. A directory the human moved to between turns stays until
/// he moves again: a turn that left it where it found it leaves it
pub fn return_home() {
    let began = TURN_START.lock().unwrap_or_else(|e| e.into_inner()).take();
    if microharness_config::config::is_loaded() && !microharness_config::config::cfg().conversation.return_home {
        return;
    }
    let (from, to) = (current(), landing());
    if from != to && began.is_none_or(|began| began != from) {
        set(&to);
        *BACK_FROM.lock().unwrap_or_else(|e| e.into_inner()) = Some(from);
    }
}

/// the agent's package was followed to a new place between turns (`conversation::follow_package_at_turn_start`): a
/// working directory at the old home, or one that is gone, goes to the new home; one the agent or the human chose
/// elsewhere stays
pub fn package_followed(old_home: &str) {
    let now = current();
    let gone = !workdir::resolve(&PathBuf::from(locations::microspace_root()), &now).is_dir();
    if now == old_home || gone {
        let to = landing();
        if to != now {
            set(&to);
        }
    }
}

fn set(cwd: &str) {
    store(cwd);
    write_cwd_id();
    announce();
}

/// a folder conversation's record of its folder (`cwd_id`, with the
/// directory's ID and volume and the names in it), written to its `meta.json`
/// on start, on every change of directory and at sleep, so that a moved or
/// renamed folder can be found again (fx-microprotocol's docs/file-sessions.md,
/// "Re-pairing"). Not for a file conversation, and not at the microspace's
/// root, where an old record is dropped. A directory that can't be read keeps
/// its old record: that is what a search for it goes by
pub fn write_cwd_id() {
    if crate::file_mode::active() {
        return;
    }
    let cwd = current();
    let at_root = cwd == ".";
    let record = if at_root { None } else { crate::pairing::cwd_id(&PathBuf::from(locations::microspace_root()).join(&cwd)) };
    if record.is_none() && !at_root {
        return;
    }
    let path = conversation::current_path();
    if !path.is_dir() {
        // a conversation just deleted: its directory is not to come back for a record
        return;
    }
    let _ = Meta::update(&path, |m| match record.and_then(|r| serde_json::to_value(r).ok()) {
        Some(value) => {
            m.other.insert(microprotocol::repair::META_KEY.into(), value);
        }
        None => {
            m.other.remove(microprotocol::repair::META_KEY);
        }
    });
}

/// the current conversation's directory, written without announcing it (the
/// launch's `--cwd`: startup's `conversation-changed` announces it next)
pub fn store(cwd: &str) {
    let _ = Meta::update(&conversation::current_path(), |m| m.cwd = Some(cwd.to_string()));
}

/// a file session's file moved to another directory: the working directory goes with it, if it
/// was in the file's old directory (`from`); announced
pub fn follow_home(from: &str, to: &str) {
    if from != to && current() == from {
        set(to);
    }
}

/// a launch's `--cwd DIR` or `--home DIR` (`flag`), checked as a `cd` is: relative to the microspace
/// root (or absolute), an existing directory, inside the microspace once its
/// symlinks are resolved. `workdir`'s form, or why not
pub fn resolve_launch(flag: &str, dir: &str) -> Result<String, String> {
    resolve_dir(dir, workdir::ROOT).map_err(|e| format!("argument {flag}: {e}"))
}

/// a directory as the file tools read a path, `base` being the directory a relative one starts from (in
/// `workdir`'s form): `$/docs/`, one relative to `base`, or an absolute one. It must exist, be reached past only the
/// links the walk takes (system, start folder or declared ones), and be inside the microspace; `workdir`'s form, or why not
pub fn resolve_dir(dir: &str, base: &str) -> Result<String, String> {
    let root = PathBuf::from(locations::microspace_root());
    let path = if let Some(rest) = dir.strip_prefix("$/") {
        root.join(rest)
    } else if Path::new(dir).is_absolute() {
        PathBuf::from(dir)
    } else {
        workdir::resolve(&root, base).join(dir)
    };
    let real = microharness_convos::confined::real_path(&path).map_err(|e| match microharness_convos::confined::link_refused(&e) {
        Some(refused) => format!("{refused}"),
        None => format!("no such directory: {dir}"),
    })?;
    if !real.is_dir() {
        return Err(format!("not a directory: {dir}"));
    }
    under_root(&real).ok_or_else(|| format!("{dir} is outside the microspace ({})", root.display()))
}

/// the last line of every human message's turn context: where the agent is and its home
/// (`[cwd: $/docs/ (home $/)]`); at home it says only `(home)`, and the turn after a return says where it came from
pub fn turn_line() -> String {
    let (cwd, home) = (current(), home());
    let back = BACK_FROM.lock().unwrap_or_else(|e| e.into_inner()).take();
    let place = if home_missing() {
        format!("home {} missing", workdir::shown(&home))
    } else if cwd == home {
        "home".to_string()
    } else {
        format!("home {}", workdir::shown(&home))
    };
    let back = back.map(|from| format!("; back from {} at turn end", workdir::shown(&from))).unwrap_or_default();
    format!("[cwd: {} ({place}){back}]", workdir::shown(&cwd))
}

/// a test run's own clock: a fixed text in place of the time, or empty for no
/// `[now: ...]` line at all (a unit test's default, so the many that match a
/// message exactly need not know the time)
pub const NOW_FOR_TESTS: &str = "MICA_TEST_NOW";

/// the line just above `[cwd: ...]` on every human message, taken as it is
/// sent: `[now: 2026-11-18 23:41:07+11:00 (Wed)]`, the machine's local zone
pub fn now_line() -> Option<String> {
    let fixed = std::env::var(NOW_FOR_TESTS).ok().or_else(|| cfg!(test).then(String::new));
    now_line_for(fixed.as_deref(), &LocalTime::now())
}

fn now_line_for(fixed: Option<&str>, at: &LocalTime) -> Option<String> {
    match fixed {
        Some("") => None,
        Some(text) => Some(format!("[now: {text}]")),
        None => Some(format!("[now: {}]", now_text(at))),
    }
}

/// `%Y-%m-%d %H:%M:%S%:z (%a)`
pub fn now_text(at: &LocalTime) -> String {
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    // 1970-01-01 was a Thursday
    let weekday = (days_from_civil(at.year, at.month, at.day) + 4).rem_euclid(7) as usize;
    format!("{} ({})", at.ymd_hms_offset(), DAYS[weekday])
}

/// what a shell's reported final directory did to the working directory
#[derive(Debug, PartialEq, Eq)]
enum Finished {
    /// a new one: kept and announced
    Moved(String),
    /// outside the microspace: refused, the old one kept
    Outside(String),
    /// the same one, or none reported (a timeout, an `exec`): nothing changes
    Stayed,
}

/// take a shell's final directory --- run-shell's reply and a `$` line's alike:
/// `cwd` in `workdir`'s form (a malformed one is not taken), or `cwd_outside`.
/// `started` is the directory the command began in, when it is known: a command that ends where it
/// began did not `cd`, so it moves nothing, whatever the working directory became while it ran (another
/// command's `cd`, a file agent's file moved)
fn take(cwd: Option<&str>, outside: Option<&str>, started: Option<&str>) -> Finished {
    // shell calls overlap on worker threads: the look at `current()` and the move are one step
    static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(cwd) = cwd.and_then(workdir::normalise) {
        if cwd == current() || started.and_then(workdir::normalise).is_some_and(|s| s == cwd) {
            return Finished::Stayed;
        }
        set(&cwd);
        return Finished::Moved(cwd);
    }
    match outside {
        Some(dir) => Finished::Outside(dir.to_string()),
        None => Finished::Stayed,
    }
}

/// a toolbox reply's result as the AI sees it: its `cwd:` row relative to the
/// root, and run-shell's final directory taken --- a new one kept and said, one
/// outside the microspace refused and said, none reported leaving it as it was
pub fn take_reply(response: &Map<String, Value>, text: String) -> String {
    take_reply_from(response, text, None)
}

/// `take_reply` for a command that began in `started` (see `take`)
pub fn take_reply_from(response: &Map<String, Value>, text: String, started: Option<&str>) -> String {
    let text = shown_row(text);
    let field = |key: &str| response.get(key).and_then(Value::as_str);
    match take(field("cwd"), field("cwd_outside"), started) {
        Finished::Moved(cwd) => with_line(text, &format!("working directory is now {} (it persists)", workdir::shown(&cwd))),
        Finished::Outside(dir) => with_line(text, &format!("refused: {dir}{CD_REFUSED} --- the working directory stays {}",
                                                           workdir::shown(&current()))),
        Finished::Stayed => text,
    }
}

/// the footer's words after the folder, when a command's `cd` left the microspace
const CD_REFUSED: &str = " is outside the microspace, and a cd outside it isn't allowed";

/// whether `line` is the footer `take_reply_from` adds for a `cd` outside the microspace
pub fn is_cd_refusal(line: &str) -> bool {
    line.starts_with("refused: ") && line.contains(CD_REFUSED)
}

/// the human's `$` or `$$` line: its shell's final directory, taken the same
/// way. A refusal is a notice to the human only; the AI sees any change on the
/// next turn line
pub fn take_shell(cwd: Option<&str>, outside: Option<&str>, started: Option<&str>) {
    if let Finished::Outside(dir) = take(cwd, outside, started) {
        events::emit(Event::Notice {
            text: format!("[cd refused: {dir} is outside the microspace --- the working directory stays {}]",
                          workdir::shown(&current())),
            voice: events::Voice::Harness, blank_after: false, separate: false, severity: events::Severity::Warning,
        });
    }
}

fn with_line(mut text: String, line: &str) -> String {
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(line);
    text
}

/// a result's leading `cwd:` row, an absolute directory, as the AI is shown
/// it: `cwd: $/docs/`. a directory outside the microspace stays absolute
pub fn shown_row(text: String) -> String {
    let Some(rest) = text.strip_prefix("cwd: ") else { return text };
    let (dir, tail) = rest.split_at(rest.find('\n').unwrap_or(rest.len()));
    match under_root(Path::new(dir)) {
        Some(cwd) => format!("cwd: {}{tail}", workdir::shown(&cwd)),
        None => text,
    }
}

/// a directory as a working directory: `relative` is lexical, so against the
/// canonical root (the toolbox's form) and the frozen one as written
pub(crate) fn under_root(dir: &Path) -> Option<String> {
    let root = PathBuf::from(locations::microspace_root());
    let canonical = std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
    workdir::relative(&canonical, dir).or_else(|| workdir::relative(&root, dir))
}

#[cfg(test)]
mod tests;
