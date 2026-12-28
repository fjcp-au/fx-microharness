//! The session's agent and its neighbours on disk: lookup, the start-up
//! pick (the most recently active one no live session holds), and the advisory
//! lock that keeps one session per agent.
//!
//! An agent lives in its own directory --- `agents/<stamp>[-<slug>]/`
//! holding its record (`segments/`, see [`record`]), `meta.json` (with its
//! `last-active`) and `attachments/`. Each session holds an exclusive
//! non-blocking flock on `<agent>/mica.lock` for its lifetime; the kernel
//! releases it when the fd dies, so a crash leaves nothing to clean up.
//! Anything in agents/ not named with a stamp (`z_archive/`, say) is not an
//! agent: never listed, picked or switched to.
//!
//! Only `agents/` is read. A microspace still holding `convos/` and no `agents/` is
//! refused at start ([`unupgraded_store`]); nothing here moves it.
//!
//! The store itself --- names, meta.json, the lock and its payload, listing,
//! resolving, renaming, archiving and deleting --- is the `microharness-convos`
//! crate's; what stays here is the session's side of it: the current
//! conversation, its record, and what is said to the human.

pub mod attachments;
pub mod in_context;
pub use microharness_convos::{meta, names};
pub mod providers;
pub mod recipient;
#[cfg(test)]
mod record_tests;
pub mod replay;
pub mod reread;
pub mod rules;
pub mod system_prompt;
pub mod unlock;

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use microharness_convos::lock::{self, Acquired, Lock};
use microharness_convos::store::Store;
use microprotocol_util::clock::LocalTime;
use microprotocol_util::locations::AGENTS_DIR;

use microharness_config::config::{self, Fallible, Fatal};
use microharness_events::events::{self, Event, Severity, Voice};
use crate::conversation;
use microharness_events::outline;
use microharness_events::record;

/// every tool, script and core the harness runs gets the agent's id (its directory name) in this
/// variable, and in the old name of it, [`CONVERSATION_ENV`], for a program that has not moved on
pub use microprotocol_util::locations::{AGENT_ENV_VAR as AGENT_ENV, CONVERSATION_ENV_VAR as CONVERSATION_ENV};
/// ... and the path of the agent's tmp folder (`$(tmp)/`) in this one, and in the old name, [`CONVERSATION_TMP_ENV`]
pub use microprotocol_util::locations::{AGENT_TMP_ENV_VAR as AGENT_TMP_ENV, CONVERSATION_TMP_ENV_VAR as CONVERSATION_TMP_ENV};
pub use microharness_convos::lock::LOCK_FILE;
pub use microharness_convos::store::{last_active, DeleteFailed, Unresolved};
#[cfg(test)]
use microharness_convos::lock::session_started;
#[cfg(test)]
use microharness_convos::store::iso_epoch;

/// the conversation this session saves to and resumes from, and the flock
/// that guards it --- one object, so the path and the lock cannot drift apart.
pub struct CurrentConversation {
    pub path: PathBuf,
    /// this session's conversation lock, or None
    lock: Option<Lock>,
    /// the conversation that lock guards (flock is per fd)
    lock_path: Option<PathBuf>,
}

static CURRENT: Mutex<Option<CurrentConversation>> = Mutex::new(None);

fn with_current<T>(f: impl FnOnce(&mut CurrentConversation) -> T) -> T {
    let mut guard = CURRENT.lock().expect("current lock");
    let current = guard.get_or_insert_with(|| CurrentConversation { path: new_path(), lock: None, lock_path: None });
    f(current)
}

/// forget the current conversation (and drop its lock)
pub fn reset() {
    *CURRENT.lock().expect("current lock") = None;
}

pub fn current_path() -> PathBuf {
    with_current(|c| c.path.clone())
}

pub fn set_current_path(path: PathBuf) {
    *STAMP.lock().expect("stamp lock") = names::stamp_of(&path);
    crate::logging::follow(&path); // the log's lines name the agent
    with_current(|c| c.path = path);
}

/// the current agent's stamp: how a package that moved is found again (its path is no longer where it was)
static STAMP: Mutex<Option<String>> = Mutex::new(None);

/// at a turn's end: when the current agent's package is gone from its path (a `git mv`, a rename of its folder or of
/// one above it, during the turn), find it again by its stamp and re-point the session at it; none found, the path
/// stays and the next write refuses to make a ghost. Returns the new path when it moved
pub fn follow_package() -> Option<PathBuf> {
    let old = current_path();
    if old.is_dir() || names::package_of(&old).is_none() {
        return None;
    }
    let stamp = STAMP.lock().expect("stamp lock").clone()?;
    store().rescan();
    let new = store().resolve(&stamp).ok().filter(|p| *p != old && p.is_dir())?;
    renamed(&old, &new);
    notice(format!("[moved: this agent's folder is now {}]", names::package_of(&new).unwrap_or(&new).display()), Severity::Info);
    Some(new)
}

/// at a turn's start: a package moved while the agent was idle or asleep (by the panel, the Finder or a shell) is
/// followed as at a turn's end, before the turn writes anything; a working directory left at the old home goes to the
/// new one. A package moved to another microspace is not found here, so the turn's first write is refused: a turn
/// never runs under the old microspace's sandbox
pub fn follow_package_at_turn_start() -> Option<PathBuf> {
    let old_home = crate::workdir::home();
    let new = follow_package()?;
    crate::workdir::package_followed(&old_home);
    Some(new)
}

/// the microspace's agents folder, `agents/` always (never `convos/`: a microspace that still has that is
/// refused at start); without a loaded config (the one-shot `--delete-agent`, `--list-agents`) the same
/// place, from the microspace's dotdir
pub fn agents_dir() -> PathBuf {
    if config::is_loaded() {
        config::cfg().agents_dir.clone()
    } else {
        microprotocol_util::microspace_dotdir().join(AGENTS_DIR)
    }
}

/// where fx-microskills puts the upgrade script on an installed machine (the user config folder's `skills` link)
const UPGRADE_SCRIPT: &str = "~/.config/fx-agents/skills/fx-agents-install/upgrades/agents-dir.py";

/// the refusal for a dotdir that holds the old store, `convos/`, and no `agents/` (None when it holds `agents/`,
/// or neither): names the upgrade script and the path, and moves nothing. The one place this text is made
pub fn unupgraded_store(dotdir: &Path) -> Option<String> {
    use microprotocol_util::locations::CONVOS_DIR;
    if dotdir.join(AGENTS_DIR).is_dir() || !dotdir.join(CONVOS_DIR).is_dir() {
        return None;
    }
    let space = dotdir.parent().unwrap_or(dotdir).display();
    Some(format!(
        "error: {dotdir} holds the old agent store, {old}/, and no {new}/: this fx-microharness reads only {new}/, and moves nothing itself.\n\
         Quit every session, then upgrade the stores: uv run {script} --root ~/Development/fx-agents --all-quiet\n\
         (for a microspace outside that tree, or a straggler: uv run {script} --microspace {space}; add --dry-run to see what would move)",
        dotdir = dotdir.display(), old = CONVOS_DIR, new = AGENTS_DIR, script = UPGRADE_SCRIPT))
}

/// the microspace's agent store, with the microspace's `tmp/` as its tmp
/// root: an anonymous session has none (nothing is written into its folder)
pub fn store() -> Store {
    let store = Store::new(agents_dir());
    if microharness_config::anonymous::active() {
        store
    } else {
        store.with_tmp(microprotocol_util::locations::microspace_tmp_dir())
             .with_root(microprotocol_util::locations::microspace_root())
    }
}

/// the microspace's agents by the names the user sees them by, as `/agent` lists them: for the slash commands' completion
pub fn agent_names() -> Vec<String> {
    store().display_listing().into_iter().map(|(_, name)| name).collect()
}

/// the tmp folder of the current agent, made if need be: None in an
/// anonymous session, or when it cannot be made
pub fn tmp_dir() -> Option<PathBuf> {
    store().ensure_tmp(&current_path()).ok().flatten()
}

/// the environment every tool, script and core of this agent gets: its id, and the path of its tmp folder
/// when it has one, each under its new name and its old one (`microprotocol_util::locations::agent_env_pairs`), and
/// its home as an absolute path (`MICA_HOME`, as it is when this is called: `cd "$MICA_HOME"` goes home), the
/// microspace's own `tmp/` (`MICA_MICROSPACE_TMP`, which `$(microspace-tmp)/` names whatever the agent's own is), and
/// the path of its own package (`MICA_MICROAGENT_CONFIG`, which `$(microagent-config)/` names) when it is one: an
/// agent of the old store, or of an anonymous session, has none
pub fn env_vars() -> Vec<(&'static str, String)> {
    let tmp = tmp_dir().map(|dir| dir.to_string_lossy().into_owned());
    let mut pairs = microprotocol_util::locations::agent_env_pairs(&env_id(), tmp.as_deref());
    pairs.push((crate::workdir::HOME_ENV_VAR, crate::workdir::home_path().to_string_lossy().into_owned()));
    if let Some(root) = store().tmp_root() {
        pairs.push((microprotocol_util::locations::MICROSPACE_TMP_ENV_VAR, root.to_string_lossy().into_owned()));
    }
    if let Some(package) = package() {
        pairs.push((microprotocol_util::locations::MICROAGENT_CONFIG_ENV_VAR, package.to_string_lossy().into_owned()));
    }
    pairs
}

/// this agent's own package (`<name>.agent/`), where it is now; None for an agent of the old store or of an
/// anonymous session
pub fn package() -> Option<PathBuf> {
    names::package_of(&current_path()).map(Path::to_path_buf)
}

/// this conversation's attachment store, next to its segments
pub fn attachments_dir() -> PathBuf {
    current_path().join("attachments")
}

/// make `dir`, a folder inside this agent's own, but never the agent's folder itself: when that is gone (a path
/// a rename left behind) this fails instead of bringing it back as an agent that holds one folder
pub fn make_dirs_in_agent(dir: &Path) -> std::io::Result<()> {
    if !current_path().is_dir() {
        return Err(std::io::Error::from(std::io::ErrorKind::NotFound));
    }
    std::fs::create_dir_all(dir)
}

/// the start-up conversation choice, locked and its record open: '-' starts a
/// new one; a name resumes that one (unresolvable: exit 2; held by another
/// live session: the holder is named, the rest listed, and the process exits);
/// none takes the most recently active one no live session holds, naming the
/// holder of each it passes over, or a new one when there is none. one that
/// cannot be opened (a damaged one) is refused with a notice, and
/// the session starts on a new conversation instead.
pub fn launch(arg: Option<&str>) -> Fallible<PathBuf> {
    sweep_stale_locks();
    store().remove_ghosts(); // what a quit or a crash after a rename left, and what earlier versions did
    if arg == Some("-") {
        return start_new_or_fail();
    }
    let path = match arg {
        Some(name) => {
            let path = find_to_start_say(name, Say::Stderr).ok_or(Fatal::Code(2))?;
            if let Some(why) = copy_refusal(&path) {
                refuse(why, Say::Stderr);
                return Err(Fatal::Code(2));
            }
            set_current_path(path.clone());
            if !acquire_lock(&path) {
                return Err(in_use(&path));
            }
            path
        }
        None => match pick_free() {
            Some(path) => path,
            None => return start_new_or_fail(),
        },
    };
    match record::open(&path) {
        Ok(torn) => {
            if let Some(text) = torn {
                notice(text, Severity::Warning);
            }
            touch(&path);
            check_root(&path);
            say_resume_note(&path);
            crate::resume::repair_at_load(); // a turn cut off by the last stop is closed before the core loads it
            Ok(path)
        }
        Err(refusal) => {
            notice(refusal.to_string(), Severity::Error);
            release_lock();
            start_new_or_fail()
        }
    }
}

/// a resumed agent's `root` is where it last ran: when that is not this microspace's root (the package was copied or
/// pulled from another machine or place), the session says so, the claude core's session file is dropped (it names a
/// session of the old place, so the core starts afresh), and the root is made this one. An agent with no `root`
/// (an anonymous one) is left alone
fn check_root(path: &Path) {
    if microharness_config::anonymous::active() || names::package_of(path).is_none() {
        return;
    }
    let now = microprotocol_util::locations::microspace_root();
    let Some(old) = meta::Meta::read(path).root().map(str::to_string) else { return };
    if same_place(&old, &now) {
        return;
    }
    let _ = std::fs::remove_file(path.join("claude-session"));
    crate::resume::note_moved_microspace(path);
    say_late(format!("[moved: this agent last ran in {old}; paths there are now under $/]"), Severity::Info);
    let _ = meta::Meta::update(path, |m| m.set_extra(meta::ROOT_KEY, &now));
}

/// the note the agent's package was left for its next start or resume (it was placed other than asked for, and why):
/// said once as a notice (it comes with the next turn's context), then removed
fn say_resume_note(path: &Path) {
    let Some(note) = meta::Meta::read(path).extra(meta::RESUME_NOTE_KEY).map(str::to_string) else { return };
    say_late(format!("[placed: {note}]"), Severity::Info);
    let _ = meta::Meta::update(path, |m| {
        m.other.remove(meta::RESUME_NOTE_KEY);
    });
}

/// notices raised while the agent is opened, said once recording has started (`say_late_notices`): a notice before that
/// is shown but not recorded, so it would never reach the next turn's context
static LATE: Mutex<Vec<(String, Severity)>> = Mutex::new(Vec::new());

fn say_late(text: String, severity: Severity) {
    LATE.lock().expect("late notices lock").push((text, severity));
}

/// say the notices held while the agent was opened: the caller has started recording, so they are recorded, and come
/// with the next turn's context
pub fn say_late_notices() {
    let held = std::mem::take(&mut *LATE.lock().expect("late notices lock"));
    for (text, severity) in held {
        notice(text, severity);
    }
}

/// whether two microspace roots are the same folder: by their canonical paths when both exist (a symlinked path, `/tmp`
/// for `/private/tmp`, is the same place), else by the text
fn same_place(a: &str, b: &str) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// why the agent at `path` refuses to start, when another package has its id (a copy): both packages named; every copy
/// refuses, as there is no tie-break (fx-agents-arch `docs/2026-11-29-agents-without-stamps-design.md`, "Starting an
/// agent"), and the fix: `--new-agent-from-copy` on the copy, which an agent runs unsandboxed, with the user's approval
/// (fx-agents-arch `docs/2026-12-06-menus-redesign-design.md`). None for an agent whose id is its own
pub fn copy_refusal(path: &Path) -> Option<String> {
    let others = store().same_id(path);
    if others.is_empty() {
        return None;
    }
    let own = names::package_of(path).unwrap_or(path);
    let named: Vec<String> = std::iter::once(own).chain(others.iter().map(PathBuf::as_path)).map(|p| p.display().to_string()).collect();
    Some(format!("[{} won't start: another package has its id, so every copy refuses until one is given a new id: {}; \
                  to fix it, ask an agent to run `fx-microharness --new-agent-from-copy PATH` on the copy (PATH: its package \
                  folder)]", display_name(path), named.join(", ")))
}

/// `find` for a start (a launch, a resume or a switch by name): a target that misses only because what it names is a
/// copy gets the copy refusal, naming the packages, rather than "no agent matching"
pub fn find_to_start(arg: &str) -> Option<PathBuf> {
    find_to_start_say(arg, Say::Notice)
}

/// where a refusal is said: a `Notice` event (stdout; the in-session switch keeps running) or stderr (a launch, which
/// exits 2: the hub keeps the last of its stderr, and the pane shows it once, as a diagnostic)
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Say {
    Notice,
    Stderr,
}

/// one refusal, said where `say` names
fn refuse(text: String, say: Say) {
    match say {
        Say::Notice => notice(text, Severity::Error),
        Say::Stderr => {
            #[cfg(test)]
            STDERR_SAID.with(|s| s.borrow_mut().push_str(&format!("{text}\n")));
            crate::entry::say_fatal(&text); // the one place a fatal start error is logged and written to stderr
        }
    }
}

#[cfg(test)]
thread_local! {
    /// what `refuse` said on stderr in this test, for a test to read (stderr itself is not captured)
    pub(crate) static STDERR_SAID: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

/// `find_to_start`, its refusals said as `say` names
pub fn find_to_start_say(arg: &str, say: Say) -> Option<PathBuf> {
    let plain = arg.is_empty() || arg == "." || arg.eq_ignore_ascii_case("current");
    if !plain && matches!(resolve(arg), Err(Unresolved::NotFound { .. })) {
        if let Some(why) = store().resolve_copy(arg).and_then(|copy| copy_refusal(&copy)) {
            refuse(why, say);
            return None;
        }
    }
    find_say(arg, say)
}

/// a named conversation another live session holds: the holder named, the
/// rest listed, for the caller to exit on
fn in_use(path: &Path) -> Fatal {
    refuse(format!("[{} is active in another window: {}]", display_name(path), holder_text(path)), Say::Stderr);
    let locked = locked_names();
    outline!("agents:");
    for (p, name) in store().display_listing() {
        let mark = if locked.contains(&file_name(&p)) { "  [in use]" } else { "" };
        outline!("  {name}{mark}");
    }
    outline!("pick one: {} <a name from the list above>", microharness_config::config::safe_mode::UI_BIN);
    Fatal::Code(2)
}

fn notice(text: String, severity: Severity) {
    events::emit(Event::Notice { text, voice: Voice::Harness, blank_after: false, separate: true, severity, });
}

/// the new agent's home (`--home DIR`), whose `agents/` folder holds its package; None: the microspace root
static NEW_FOLDER: Mutex<Option<PathBuf>> = Mutex::new(None);

/// make new agents' packages in `folder` (the launch's `--home`)
pub fn set_new_folder(folder: PathBuf) {
    *NEW_FOLDER.lock().expect("new folder lock") = Some(folder);
}

/// a test's own `--home` ends with it
#[cfg(test)]
pub(crate) fn reset_new_folder() {
    *NEW_FOLDER.lock().expect("new folder lock") = None;
}

/// the name the launch's new agent is made under (`--name`); taken by the first agent made
static NEW_NAME: Mutex<Option<String>> = Mutex::new(None);

/// make the launch's new agent under `name` (`--name`), or under none
pub fn set_new_name(name: Option<String>) {
    *NEW_NAME.lock().expect("new name lock") = name;
}

/// a new agent's folder on disk, and the file it is about: a file agent sits beside its file as `<file>.agent`; a
/// folder agent in the `agents/` folder of `--home`'s folder, else of the microspace root, as `<slug>.agent` when the launch named it
/// (`set_new_name`, its name free), else `new-agent.agent` (`new-agent-2.agent`, ... while one is there). An anonymous
/// folder's agents are made in its state dir's `agents/` as before. The agent's path (its package's `conversation/`
/// folder). A package that can't be made is an error naming the folder and the reason, never an agent of the old
/// store made instead. `attached`: a file agent's file counts (a launch), else the agent is a folder agent
/// (`/agent-new`)
fn make_agent(attached: bool) -> std::io::Result<PathBuf> {
    let root = PathBuf::from(microprotocol_util::locations::microspace_root());
    let (folder, file) = match crate::file_mode::file().filter(|_| attached) {
        Some(file) => {
            let full = root.join(&file);
            (full.parent().map_or_else(|| root.clone(), Path::to_path_buf), full.file_name().map(|n| n.to_string_lossy().into_owned()))
        }
        None => (NEW_FOLDER.lock().expect("new folder lock").clone().unwrap_or_else(|| root.clone()), None),
    };
    // a name taken since the launch's check: made unnamed, for `name_as` to refuse as before
    let name = NEW_NAME.lock().expect("new name lock").take().filter(|name| !is_reserved(name) && store().holder_of_name(name).is_none());
    store().new_named_agent(&folder, file.as_deref(), name.as_deref(), no_stamp_taken).map_err(|e| {
        std::io::Error::new(e.kind(), format!("could not make the agent's package in {}: {}", folder.display(),
                                              microprotocol_util::pyfmt::oserror(&e, None)))
    })
}

/// a launch's new conversation, or the launch's failure: the error said, exit 2
fn start_new_or_fail() -> Fallible<PathBuf> {
    start_new().map_err(|e| {
        refuse(format!("[ERROR: {e}]"), Say::Stderr);
        Fatal::Code(2)
    })
}

/// a new conversation, made the session's: locked, its record created, active now
pub fn start_new() -> std::io::Result<PathBuf> {
    let path = make_agent(true)?; // the one place an agent is made
    let path = adopt_new(path);
    say_resume_note(&path);
    Ok(path)
}

/// a new folder agent's package, made and not yet anyone's (`/agent-new`: the live agent carries on when it can't be
/// made); `adopt_new` makes it the session's
pub fn make_folder_agent() -> std::io::Result<PathBuf> {
    make_agent(false)
}

/// the session takes the new conversation `path` (made by `make_agent`): locked, its record created, active now. The
/// note where its package was placed stays in the package, for the MICA that opens it to say
pub fn adopt_new(path: PathBuf) -> PathBuf {
    set_current_path(path.clone());
    acquire_lock(&path); // cannot contend: a fresh stamp
    if let Err(e) = record::create(&path) {
        notice(format!("[ERROR: could not create the agent's conversation record ({})]", microprotocol_util::pyfmt::oserror(&e, None)), Severity::Error);
    }
    touch(&path);
    path
}

/// an agent's name as a message or a lock set gives it: `<stamp>[-<slug>]`, an old agent's folder name, a package's from
/// its files
pub fn file_name(path: &Path) -> String {
    names::dir_name(path)
}

/// the name the user sees an agent by, in every message, listing and prompt: its name, a file agent's path, else its
/// package's folder name; never its stamp where it has another (`Store::display_name`). Each one is a target that
/// `find` resolves to the agent
pub fn display_name(path: &Path) -> String {
    store().display_name(path)
}

/// the most recently active conversation no live session holds, locked and
/// made the session's; the holder of each one passed over is named. None when
/// there are none, or every one is held. A copy is never among them: `paths` leaves copies out
fn pick_free() -> Option<PathBuf> {
    let _ = std::fs::create_dir_all(agents_dir());
    let mut convos: Vec<(i64, i64, PathBuf)> = paths().into_iter()
        .map(|p| (last_active(&p), conversation::names::stamp_epoch(&p), p)).collect();
    convos.sort_by(|a, b| b.cmp(a)); // most recently active first; a tie goes to the newer stamp, then the later name
    for (_, _, path) in convos {
        set_current_path(path.clone());
        if acquire_lock(&path) {
            return Some(path);
        }
        notice(format!("[{} is active in another window: {} --- passed over]", display_name(&path), holder_text(&path)),
               Severity::Warning);
    }
    None
}

/// this session works on the conversation now: meta.json's last-active, its
/// `ended` and `archived` marks cleared (a start, a resume or a turn means it is
/// at work again, so nothing archives it), and its tmp folder made
pub fn touch(path: &Path) {
    let _ = meta::Meta::update(path, |m| {
        m.last_active = Some(LocalTime::now().iso_seconds());
        m.clear_done_marks();
    });
    let _ = store().ensure_tmp(path);
}

/// a human spoke to this conversation now: meta.json's last-human (see `link::is_human_line` for what counts)
pub fn touch_human(path: &Path) {
    let _ = meta::Meta::update(path, |m| m.last_human = Some(LocalTime::now().iso_seconds()));
}

/// the conversation directories: every subdir of agents/ carrying a stamp name (not a ghost)
pub fn paths() -> Vec<PathBuf> {
    store().paths()
}

/// a core that has ended may have left a ghost at the path it was started on, when that conversation was renamed meanwhile
/// (the core writes its session file there when its turn ends): remove it when it is one
pub fn remove_ghost(path: &Path) -> bool {
    store().remove_ghost(path)
}

/// resolve an /agent, /agent-rename or /agent-delete target: '.' or `current` (in any case) for the
/// current one, full directory name, a leading part of the stamp, unique six-digit time,
/// or unique slug. None with a message printed when nothing or too much
/// matches; an empty arg lists the conversations instead.
pub fn find(arg: &str) -> Option<PathBuf> {
    find_say(arg, Say::Notice)
}

/// `find`, its two refusals (no match, ambiguous) said as `say` names; the listings stay on stdout
pub fn find_say(arg: &str, say: Say) -> Option<PathBuf> {
    if arg == "." || arg.eq_ignore_ascii_case("current") {
        return Some(current_path());
    }
    if arg.is_empty() {
        sweep_stale_locks();
        let convos = store().display_listing();
        if convos.is_empty() {
            outline!("[no agents in {}]", agents_dir().display());
        } else {
            outline!("agents:");
            let current = current_path();
            for (path, name) in convos {
                let marker = if same_place(&path.to_string_lossy(), &current.to_string_lossy()) {
                    " (current)"
                } else {
                    match record::check(&path) {
                        Some(_) => " (unreadable)",
                        None => "",
                    }
                };
                outline!("  {name}{marker}");
            }
        }
        return None;
    }
    match resolve(arg) {
        Ok(path) => Some(path),
        Err(Unresolved::NotFound { listed }) => {
            refuse(format!("[ERROR: no agent matching '{arg}']"), say);
            for name in listed {
                outline!("  {name}");
            }
            None
        }
        Err(Unresolved::Ambiguous { listed }) => {
            refuse(format!("[ERROR: '{arg}' matches {} agents --- be specific:]", listed.len()), say);
            for name in listed {
                outline!("  {name}");
            }
            None
        }
    }
}

/// the conversation a non-empty target names (full directory name, a leading
/// part of the stamp, unique six-digit time, or unique slug), saying nothing:
/// `find` and the one-shot `--delete-agent` share it. Only agents/'s own
/// subdirectories are candidates, so an archived conversation is never one.
pub fn resolve(arg: &str) -> Result<PathBuf, Unresolved> {
    store().resolve(arg)
}

/// delete an agent, as /agent-delete and the one-shot `--delete-agent` do:
/// its folder (its package's, for a package) goes to the Bin, so the Finder
/// can put it back; `Some` where it went (`None` off macOS, where it is
/// removed). Refused while another live session holds its flock (taken here,
/// and kept until the folder is gone, so no session can start on it
/// meanwhile). When it is this window's own agent its record is closed first,
/// and reopened if the move fails.
pub fn delete_dir(path: &Path) -> Result<Option<PathBuf>, DeleteFailed> {
    let current = path == current_path();
    store().bin_hooked(path, holds(path), || {
        if current {
            record::close();
        }
    }, || {
        if current {
            let _ = record::open(path); // what is left of it, if it can still be opened
        }
    }).map_err(|e| match e {
        DeleteFailed::Locked(_) => DeleteFailed::Locked(holder_text(path)),
        other => other,
    })
}

/// a fresh agent directory: agents/YYYY-MM-DD-hhmmss±HHMM, local time.
/// stamps have one-second resolution: a stamp already on disk (a /new-agent in
/// the same second a conversation was created) steps forward a second rather
/// than reusing --- and overwriting --- that conversation.
pub fn new_path() -> PathBuf {
    store().new_path(no_stamp_taken)
}

/// nothing outside the store takes a stamp: the store's own claim keeps ids apart (`store/claim.rs`), and no session
/// log names one now
pub(crate) fn no_stamp_taken(_stamp: &str) -> bool {
    false
}

/// the conversation's id for the tools' environment: its directory name
pub fn env_id() -> String {
    file_name(&current_path())
}

/// tell the front ends the current conversation's meta, whole: `meta-changed` (`starred` and `stay_awake`,
/// `false` sent as such). At a start, and on every change
pub fn announce_meta() {
    let meta = meta::Meta::read(&current_path());
    events::emit(Event::MetaChanged { starred: meta.starred(), stay_awake: meta.stay_awake() });
}

/// push the current conversation's ID to the tab title and OSC 775, then its
/// working directory, its progress and its meta
pub fn sync_id() {
    let path = current_path();
    events::emit(Event::ConversationChanged {
        id:    conversation::names::conversation_id(&path), // the wire's short id; the user's display name is the terminal's alone
        stamp: conversation::names::stamp_of(&path).unwrap_or_default(),
    });
    crate::workdir::announce();
    crate::progress::at_start();
    announce_meta();
    crate::cores::limited::announce(); // the limit, or none: a switch clears a client's mark
    crate::audit::refresh_who(); // the audit log's entries name this conversation from here on
}

// --- conversation locks ---------------------------------------------------------------

/// the one-line identity of a conversation's lock holder
pub fn lock_payload(path: &Path, held: bool) -> String {
    if held {
        lock::payload()
    } else {
        lock::holder_summary(path)
    }
}

/// an in-use message's holder: the payload's identity, and the `lsof`
/// hint when that is not a live MICA session
pub fn holder_text(path: &Path) -> String {
    format!("{}{}", lock_payload(path, false), unlock::stale_hint(path))
}

/// this session's lock guards `path`
pub fn holds(path: &Path) -> bool {
    with_current(|c| c.lock_path.as_deref() == Some(path))
}

/// another live session holds `path`: its flock probed and let go at once (a switch checks, then hands the agent to a
/// new MICA, which takes the lock itself)
pub fn held_elsewhere(path: &Path) -> bool {
    !holds(path) && store().is_held(path)
}

/// take this session's exclusive advisory flock on the conversation --- non-
/// blocking; a swap keeps the old lock until the new one is in hand. best-effort
/// on failures the human can fix (a warning, never a refused start).
pub fn acquire_lock(path: &Path) -> bool {
    if with_current(|c| c.lock_path.as_deref() == Some(path)) {
        return true; // already ours (flock would conflict with our own fd)
    }
    #[cfg(test)]
    lock::accept_program_prefix("microharness_core-"); // the test binary holds locks as a MICA session
    let file = match Lock::acquire(path) {
        Ok(Acquired::Held(file)) => file,
        Ok(Acquired::Busy) => return false, // another live session holds this conversation
        Err(e) => {
            events::emit(Event::Notice {
                text: format!("[WARNING: no conversation lock ({}) --- another process could corrupt this \
                                       agent's conversation if it resumes it]", microprotocol_util::pyfmt::oserror(&e, None)),
                voice: Voice::Harness,
                blank_after: false, separate: true, severity: Severity::Warning,
            });
            return true;
        }
    };
    with_current(|c| {
        if let Some(old) = c.lock.replace(file) {
            old.release(); // the old fd closes here: swap, not gap
        }
        c.lock_path = Some(path.to_path_buf());
    });
    true
}

/// drop the conversation lock (switching away, or quitting)
pub fn release_lock() {
    with_current(|c| {
        if let Some(old) = c.lock.take() {
            old.release(); // the payload emptied while still holding the flock
        }
        c.lock_path = None;
    });
}

/// a conversation directory moved: our flock rode along; renaming the current
/// one re-points the session
pub fn renamed(old: &Path, new: &Path) {
    let repoint = with_current(|c| {
        if c.lock_path.as_deref() == Some(old) {
            c.lock_path = Some(new.to_path_buf());
        }
        c.path == old
    });
    record::renamed(old, new);
    if repoint {
        point_at(new);
        crate::audit::refresh_who(); // its name is part of the agent's address
    }
}

/// the words a command argument gives a meaning of its own (`all` agents, a setting's `default`): never an agent's name
pub const RESERVED_NAMES: [&str; 2] = ["all", "default"];

/// `name` is one of `RESERVED_NAMES`, whatever its case
pub fn is_reserved(name: &str) -> bool {
    RESERVED_NAMES.iter().any(|word| name.trim().eq_ignore_ascii_case(word))
}

/// name a conversation: `-{slug}` appended to its stamp (slugs are unique
/// across conversations), and the name as typed kept in its meta (`name`),
/// for a title with its capitals and punctuation. The new path (the same
/// when the slug is already its name), or the notice refusing it
pub fn name_as(path: &Path, name: &str) -> Result<PathBuf, (String, Severity)> {
    use microharness_convos::store::RenameFailed;
    let error = |text: String| Err((text, Severity::Error));
    if is_reserved(name) {
        return error(format!("[ERROR: '{}' is reserved (`/emergency-on all`, `/provider default`): choose another name]", name.trim()));
    }
    let own = with_current(|c| c.lock_path.clone());
    match store().rename(path, name, own.as_deref()) {
        Ok(done) => {
            if done.moved {
                renamed(path, &done.path);
            }
            Ok(done.path)
        }
        Err(RenameFailed::Empty { name }) => error(format!("[ERROR: '{name}' slugifies to nothing]")),
        Err(RenameFailed::NoStamp) => error(format!("[ERROR: {} has no timestamp stamp --- rename it manually]", display_name(path))),
        Err(RenameFailed::Taken { slug, by }) => error(format!("[ERROR: name '{slug}' is taken by {by} --- rename that one first]")),
        Err(RenameFailed::FileAgent) => error(format!("[ERROR: {} is a file agent: its file names it --- rename the file]", display_name(path))),
        Err(RenameFailed::Exists(to)) => error(format!("[ERROR: {to} already exists]")),
        Err(RenameFailed::Locked(_)) => Err((format!("[{} is active in another window: {} --- rename refused]", display_name(path), holder_text(path)),
                                             Severity::Warning)),
        Err(RenameFailed::Io(e)) => error(format!("[ERROR: rename failed: {}]", microprotocol_util::pyfmt::oserror(&e, None))),
    }
}

/// make `path` the session's conversation, with everything keyed on it
pub fn point_at(path: &Path) {
    set_current_path(path.to_path_buf());
    touch(path);
    sync_id();
    // a rename or a package move: a toolbox that holds the shells keeps running, and takes the new name and home;
    // one kept for this same agent (a package move with no `agent-shells`) takes the new home too
    let agent = env_id();
    if !crate::cores::toolhost::follow_rename(&agent)
        && crate::cores::toolhost::conversation().as_deref() == Some(agent.as_str())
    {
        crate::cores::toolhost::sync_identity();
    }
}

/// the conversation names another live session holds --- one probe flock each,
/// released at once; our own held conversation is excluded. a free one whose
/// lock record names a dead pid or another program has that record cleared
pub fn locked_names() -> std::collections::BTreeSet<String> {
    let own = with_current(|c| c.lock_path.clone());
    store().locked_names_with(own.as_deref(), unlock::log_cleared)
}

/// the probe of every conversation's flock, for its side effect: stale lock
/// records cleared (at launch, and with the bare listing), so readers that
/// never flock rarely see a false "in use"
pub fn sweep_stale_locks() {
    locked_names();
}

/// the conversation this session's lock guards (test introspection)
#[cfg(test)]
pub(crate) fn held_lock_path() -> Option<PathBuf> {
    with_current(|c| c.lock_path.clone())
}

#[cfg(test)]
mod tests;
