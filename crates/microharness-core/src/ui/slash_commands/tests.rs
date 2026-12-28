//! The slash commands (and the conversation commands they run), plus the
//! shared in-process fixture the other `tests` modules of this crate use.
//!
//! Every test holds the global serial lock through [`Fx`] (a throwaway HOME,
//! XDG dirs and microspace, the frozen config rebuilt from it).

use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

use microprotocol_testkit::{Entered, Env};
use serde_json::Value;

use super::*;
use crate::cores::Session;
use microharness_config::config;
use crate::conversation::{self, system_prompt};
use microharness_events::record;
use microprotocol_util::clock::LocalTime;
use microprotocol::entry::{Body, Entry};
use microprotocol::segment::{self, Writer};

/// whether an agent's call of the line asks nothing: its command's tool has gate none
fn is_safe(line: &str) -> bool {
    use crate::tools::slash_tools::{gate_of, Gate};
    line.starts_with('/') && command_of(line).and_then(gate_of) == Some(Gate::None)
}

/// capture through the event layer (the module-under-test's output path)
pub(crate) fn ecap<T>(f: impl FnOnce() -> T) -> (T, String) {
    microharness_events::events::intercept(f)
}

pub(crate) const STAMP_A: &str = "2026-01-03-140509+0100";
pub(crate) const STAMP_B: &str = "2026-01-04-090000+0100";

/// an entered test environment with the config loaded from it
pub(crate) struct Fx {
    _entered: Entered, // dropped first: the cwd and env vars come back before the tree goes
    pub(crate) env: Env,
}

impl Fx {
    pub(crate) fn new() -> Fx {
        Fx::with(|_| {})
    }

    /// `setup` edits the files before the config loads
    pub(crate) fn with(setup: impl FnOnce(&Env)) -> Fx {
        let env = microharness_config::config::tests::test_env();
        setup(&env);
        let entered = env.enter();
        crate::reload_config().expect("the test config loads");
        conversation::reset_new_folder();
        conversation::set_new_name(None);
        Fx { _entered: entered, env }
    }

    pub(crate) fn convos(&self) -> PathBuf {
        config::cfg().agents_dir.clone()
    }

    /// a conversation directory whose segment holds one `user` entry per text
    pub(crate) fn convo(&self, name: &str, texts: &[&str]) -> PathBuf {
        let dir = self.convos().join(name);
        let mut writer = Writer::create(&dir, &LocalTime::now()).unwrap();
        for text in texts {
            writer.append(&Entry::now(&Body::User { text: (*text).into() })).unwrap();
        }
        writer.sync().unwrap();
        dir
    }

    /// a conversation with an empty segment
    pub(crate) fn sys_only(&self, name: &str) -> PathBuf {
        self.convo(name, &[])
    }

    /// the one conversation a session worked on: a last-active in its meta.json
    pub(crate) fn pointer(&self) -> String {
        let touched: Vec<String> = conversation::paths().iter()
            .filter(|p| conversation::meta::Meta::read(p).last_active.is_some()).map(|p| conversation::file_name(p)).collect();
        assert_eq!(touched.len(), 1, "{touched:?}");
        touched[0].clone()
    }
}

/// the `user` texts of a segment's entries
fn user_texts(entries: &[Entry]) -> Vec<String> {
    entries.iter().filter(|e| e.kind() == "user").filter_map(|e| e.get("text").and_then(Value::as_str).map(str::to_string)).collect()
}

/// the `user` texts the open record holds
pub(crate) fn texts() -> Vec<String> {
    user_texts(&record::entries())
}

/// the `user` texts of a conversation on disk
pub(crate) fn texts_of(conversation: &Path) -> Vec<String> {
    user_texts(&segment::load(conversation).unwrap().entries)
}

/// make `path` current, with a new empty record open on it
pub(crate) fn start_at(path: &Path) {
    conversation::set_current_path(path.to_path_buf());
    record::create(path).unwrap();
}

/// the REPL's session: the conversation itself is on disk
pub(crate) fn session() -> Session {
    Session::default()
}

/// run a typed slash command, capturing what it printed (through the event
/// layer, so it works under a pinned front end too)
pub(crate) fn run(line: &str, s: &mut Session) -> (bool, String) {
    microharness_events::events::intercept(|| handle(line, s))
}

/// another live session's flock on a conversation (held while the file lives)
pub(crate) fn flock_other(dir: &Path) -> std::fs::File {
    let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false)
        .open(dir.join(conversation::LOCK_FILE)).unwrap();
    // SAFETY: flock on an fd we own
    assert_eq!(unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }, 0);
    file
}

/// a probe flock on the conversation's lock file succeeds (released at once)
pub(crate) fn lock_is_free(dir: &Path) -> bool {
    let Ok(file) = std::fs::OpenOptions::new().read(true).write(true).open(dir.join(conversation::LOCK_FILE)) else {
        return true;
    };
    // SAFETY: flock on an fd we own
    unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) == 0 }
}

/// the agent a queued switch goes to
pub(crate) fn queued() -> Option<PathBuf> {
    crate::switch::queued_for_tests()
}

/// take the queued switch as a MICA with no container does: the arguments of the exec it would run
pub(crate) fn re_executed() -> Vec<String> {
    crate::restart::REEXEC_SEEN.lock().unwrap().clear();
    assert_eq!(crate::switch::switching(), Some(1), "the test's exec does not happen");
    let mut seen = crate::restart::REEXEC_SEEN.lock().unwrap().clone();
    assert_eq!(seen.len(), 1, "{seen:?}");
    seen.remove(0)
}

// --- _resolve_command ----------------------------------------------------------------

const CASES: [&str; 4] = ["quit", "exit", "bye", "goodbye"];

#[test]
fn test_resolve_exact_and_prefixes() {
    assert_eq!(resolve("quit", &CASES), Some("quit"));
    assert_eq!(resolve("q", &CASES), Some("quit"));
    assert_eq!(resolve("qui", &CASES), Some("quit"));
    assert_eq!(resolve("exit", &CASES), Some("exit"));
    assert_eq!(resolve("ex", &CASES), Some("exit"));
    assert_eq!(resolve("b", &CASES), Some("bye"));
    assert_eq!(resolve("goodb", &CASES), Some("goodbye"));
}

#[test]
fn test_resolve_ambiguous_and_unknown() {
    assert_eq!(resolve("", &CASES), None);
    assert_eq!(resolve("x", &CASES), None);
    assert_eq!(resolve("quits", &CASES), None);
}

#[test]
fn test_resolve_exact_wins_over_future_prefix_conflict() {
    let c = ["quit", "quiet", "exit"];
    assert_eq!(resolve("q", &c), None);
    assert_eq!(resolve("qui", &c), None);
    assert_eq!(resolve("quit", &c), Some("quit"));
    assert_eq!(resolve("quie", &c), Some("quiet"));
}

#[test]
fn test_resolve_new_names_and_old_names_reach_the_same_canonical_name() {
    for (old, new) in [("new-convo", "agent-new"), ("new-agent", "agent-new"), ("switch-convo", "agent"), ("switch-agent", "agent"),
                       ("rename-convo", "agent-rename"), ("rename-agent", "agent-rename"), ("delete-convo", "agent-delete"),
                       ("delete-agent", "agent-delete"), ("compact-convo", "context-compact"), ("compact-agent", "context-compact"),
                       ("convo", "agent"), ("microagents", "agent"), ("agents", "agent"), ("open-file-viewer", "file-view"),
                       ("open-file-editor", "file-edit"), ("star", "star-on"), ("unstar", "star-off"),
                       ("stay-awake", "stay-awake-on"), ("allow-sleep", "stay-awake-off"), ("restart", "agent-restart")] {
        assert_eq!(resolve(new, &COMMANDS), Some(new), "{new}");
        assert_eq!(resolve(old, &COMMANDS), Some(new), "{old}");
    }
}

#[test]
fn test_res_reaches_resume_start_and_restart_stays_the_agent_restart_alias() {
    // /res is the one command that starts with it; /rest matches nothing (an alias matches whole only); /restart is whole
    assert_eq!(resolve("res", &COMMANDS), Some("resume-start"));
    assert_eq!(resolve("resume", &COMMANDS), Some("resume-start"));
    assert_eq!(resolve("rest", &COMMANDS), None);
    assert_eq!(resolve("restart", &COMMANDS), Some("agent-restart"));
    assert_eq!(resolve("re", &COMMANDS), None);
}

#[test]
fn test_aliases_never_join_prefix_matching() {
    // the initials keep their commands; an alias matches whole only
    assert_eq!(resolve("m", &COMMANDS), Some("model"));
    assert_eq!(resolve("n", &COMMANDS), Some("agent-new"));
    assert_eq!(resolve("s", &COMMANDS), Some("agent"));
    assert_eq!(resolve("d", &COMMANDS), Some("agent-delete"));
    assert_eq!(resolve("e", &COMMANDS), Some("exit"));
    assert_eq!(resolve("st", &COMMANDS), Some("star-on"));
    assert_eq!(resolve("stay", &COMMANDS), None, "stay-awake-on and stay-awake-off");
    assert_eq!(resolve("ren", &COMMANDS), None, "an alias's prefix is not the alias");
    assert_eq!(resolve("new-c", &COMMANDS), None);
    assert_eq!(resolve("conv", &COMMANDS), None);
    assert_eq!(resolve("micro", &COMMANDS), None);
    for (alias, _) in ALIASES {
        assert!(!COMMANDS.contains(&alias), "{alias} is an alias, not a command");
    }
}

#[test]
fn test_slash_a_is_ambiguous_and_names_attachments_and_agents() {
    let _fx = Fx::new();
    assert_eq!(resolve("a", &COMMANDS), None);
    let (_, out) = run("/a", &mut session());
    assert!(out.contains("ambiguous") && out.contains("/attachments") && out.contains("/agent,"), "{out}");
    assert_eq!(resolve("at", &COMMANDS), Some("attachments"));
    assert_eq!(resolve("ag", &COMMANDS), None);
    assert_eq!(resolve("agent", &COMMANDS), Some("agent"), "the exact name wins over its longer kin");
}

#[test]
fn test_repointing_and_safe_act_on_the_aliased_forms() {
    assert!(is_safe("/restart") && is_safe("/open-file-viewer x"));
    assert!(!is_safe("/new-convo") && !is_safe("/new-agent") && !is_safe("/microagents"));
    let _fx = Fx::new();
    for line in ["/switch-convo x", "/switch-agent x", "/new-agent", "/delete-convo .", "/delete-agent ."] {
        reset();
        let mut s = session();
        assert!(run_for_tool(line, &mut s).starts_with("queued:"), "{line}");
        assert_eq!(*DEFERRED.lock().unwrap(), vec![line.to_string()]);
    }
    reset();
}

// --- /new-convo and /switch-convo ---------------------------------------------------------

#[test]
fn test_new_convo_switches_and_clears() {
    let fx = Fx::new();
    let mut s = session();
    let (quit, out) = run("/new-convo", &mut s);
    assert!(!quit);
    assert_eq!(texts(), Vec::<String>::new());
    let current = queued().expect("a switch to the new agent");
    assert_eq!(current, conversation::current_path());
    let package = microharness_convos::names::package_of(&current).expect("a new agent is a package").to_path_buf();
    // made in the root's `agents/` folder
    assert_eq!(package.parent(), fx.convos().parent().and_then(std::path::Path::parent).map(|root| root.join("agents")).as_deref());
    assert!(segment::segments_dir(&current).is_dir()); // created immediately
    assert!(out.contains("new agent:"), "{out}");
}

/// the texts of the notices the open record holds
fn recorded_notices() -> Vec<String> {
    record::entries().iter().filter(|e| e.kind() == "notice")
        .filter_map(|e| e.get("text").and_then(Value::as_str).map(str::to_string)).collect()
}

/// one agent per process: the new agent's MICA says where its package was placed, at its start, so this one leaves the
/// note in the package and says nothing of it
#[test]
fn test_a_new_agent_made_mid_session_leaves_where_its_package_was_placed_for_its_own_start() {
    let _fx = Fx::new();
    let root = std::path::PathBuf::from(microprotocol_util::locations::microspace_root());
    conversation::set_new_folder(root.join("tmp").join("gen")); // `$/tmp` is generated: no place for an agent
    record::start_recording(); // the session is past its startup replay
    handle("/new-convo", &mut session()); // not captured: a captured notice is not recorded as one
    conversation::reset_new_folder();
    record::stop_recording();
    let fresh = queued().expect("a switch to the new agent");
    crate::switch::reset();
    let recorded = recorded_notices();
    assert!(!recorded.iter().any(|t| t.starts_with("[placed: ")), "{recorded:?}");
    let meta = microharness_convos::meta::Meta::read(&fresh);
    let note = meta.extra(microharness_convos::meta::RESUME_NOTE_KEY).unwrap_or_default();
    assert!(note.contains("$/tmp/gen is not a place for an agent"), "{note}");
}

/// attach `file` (made beside the package) to an agent, with `kind` as its view when given
fn attach(conversation: &Path, file: &str, kind: Option<&str>) {
    let package = microharness_convos::names::package_of(conversation).expect("a package");
    std::fs::write(package.parent().unwrap().join(file), "# Notes\n").unwrap();
    microharness_convos::store::set_agent_field(conversation, "about", file).unwrap();
    if let Some(kind) = kind {
        microharness_convos::meta::Meta::update(conversation, |m| m.set_extra("kind", kind)).unwrap();
    }
}

/// file mode off again when a test ends, passed or not
struct Detached;
impl Drop for Detached {
    fn drop(&mut self) {
        crate::file_mode::reset_for_tests();
    }
}

/// `/agent-new` that can't make its package fails with the reason, and the live agent carries on (142507)
#[test]
fn test_agent_new_that_cannot_make_its_package_fails_and_the_live_agent_carries_on() {
    let fx = Fx::new();
    let live = conversation::start_new().unwrap();
    let root = microprotocol_util::locations::microspace_root();
    std::fs::write(std::path::Path::new(&root).join("blocker"), "a file, not a folder").unwrap();
    conversation::set_new_folder(std::path::Path::new(&root).join("blocker").join("inside"));
    let (_, out) = ecap(|| handle("/agent-new", &mut session()));
    conversation::reset_new_folder();
    assert!(out.contains("/agent-new failed") && out.contains("blocker"), "{out}");
    assert!(queued().is_none(), "no switch to a new agent");
    assert_eq!(conversation::current_path(), live, "the live agent is still the session's");
    assert!(!lock_is_free(&live), "its lock is still held");
    let _ = &fx;
}

#[test]
fn test_a_new_agent_made_from_an_attached_agent_is_a_folder_agent() {
    let _fx = Fx::new();
    let _detached = Detached;
    let editor = conversation::start_new().unwrap();
    attach(&editor, "notes.md", Some("editor"));
    assert!(crate::file_mode::attach_from_package(&editor) && crate::file_mode::active());
    let (_, out) = ecap(|| handle("/agent-new", &mut session()));
    assert!(out.contains("new agent:"), "{out}");
    assert!(!crate::file_mode::active());
    let fresh = queued().expect("a switch to the new agent");
    let package = microharness_convos::names::package_of(&fresh).unwrap();
    assert!(microharness_convos::store::read_agent_json(package).unwrap().about.is_none(), "beside no file");
}

#[test]
fn test_new_convo_takes_no_argument_the_provider_picks_the_core() {
    let fx = Fx::new();
    let mut s = session();
    conversation::set_current_path(fx.convos().join(STAMP_A));
    record::create(&conversation::current_path()).unwrap();
    let before = conversation::current_path();
    for line in ["/new-convo claude", "/convo new micro"] {
        let (_, out) = run(line, &mut s);
        assert!(out.contains("/agent-new takes no argument") && out.contains("/provider NAME"), "{line}: {out}");
        assert_eq!(conversation::current_path(), before, "nothing started");
    }
    let (_, out) = run("/new-convo", &mut s);
    assert!(out.contains("new agent:") && !out.contains("core"), "{out}");
    assert_ne!(conversation::current_path(), before);
}

#[test]
fn test_rename_convo_fresh_current_renames_file() {
    let fx = Fx::new();
    let current = fx.convos().join(STAMP_A);
    conversation::set_current_path(current.clone());
    record::create(&conversation::current_path()).unwrap();
    let (_, out) = run("/rename-convo . Quick Brown Fox", &mut session());
    let renamed = fx.convos().join(format!("{STAMP_A}-quick-brown-fox"));
    assert!(renamed.exists() && !current.exists());
    assert_eq!(conversation::current_path(), renamed);
    assert!(out.contains("renamed to"), "{out}");
}

// --- /star and /unstar ---------------------------------------------------------------------

#[test]
fn star_and_unstar_set_the_current_agent_s_starred_in_its_meta_and_say_so() {
    use microharness_convos::meta::Meta;
    let fx = Fx::new();
    let current = fx.convos().join(STAMP_A);
    conversation::set_current_path(current.clone());
    record::create(&current).unwrap();
    assert!(!Meta::read(&current).starred());
    let (_, out) = run("/star", &mut session());
    assert!(out.contains("[starred]"), "{out}");
    assert!(Meta::read(&current).starred());
    assert!(std::fs::read_to_string(current.join("meta.json")).unwrap().contains("\"starred\":true"));
    let (_, out) = run("/star", &mut session());
    assert!(out.contains("[already starred]"), "{out}");
    let (_, out) = run("/unstar", &mut session());
    assert!(out.contains("[unstarred]"), "{out}");
    assert!(!Meta::read(&current).starred());
    assert!(!std::fs::read_to_string(current.join("meta.json")).unwrap().contains("starred"), "no key when not starred");
    let (_, out) = run("/unstar", &mut session());
    assert!(out.contains("[already not starred]"), "{out}");
}

#[test]
fn only_a_change_of_the_star_sends_meta_changed() {
    let fx = Fx::new();
    let current = fx.convos().join(STAMP_A);
    conversation::set_current_path(current.clone());
    record::create(&current).unwrap();
    let sent = || events::test_recorded().into_iter().filter(|l| l.contains("meta-changed")).collect::<Vec<_>>();
    events::test_record_on();
    run("/star", &mut session());
    assert_eq!(sent(), [r#"{"type":"meta-changed","starred":true,"stay_awake":false}"#]);
    let (_, out) = run("/star", &mut session());
    assert!(out.contains("[already starred]"), "{out}");
    assert_eq!(sent().len(), 1, "no change, no event: {:?}", sent());
    run("/unstar", &mut session());
    assert_eq!(sent().last().unwrap(), r#"{"type":"meta-changed","starred":false,"stay_awake":false}"#);
    let (_, out) = run("/unstar", &mut session());
    assert!(out.contains("[already not starred]"), "{out}");
    assert_eq!(sent().len(), 2, "{:?}", sent());
}

#[test]
fn stay_awake_and_allow_sleep_set_the_flag_and_send_meta_changed_only_on_a_change() {
    use microharness_convos::meta::Meta;
    let fx = Fx::new();
    let current = fx.convos().join(STAMP_A);
    conversation::set_current_path(current.clone());
    record::create(&current).unwrap();
    let sent = || events::test_recorded().into_iter().filter(|l| l.contains("meta-changed")).collect::<Vec<_>>();
    events::test_record_on();
    let (_, out) = run("/stay-awake now", &mut session());
    assert!(out.contains("[usage: /stay-awake-on --- no argument"), "{out}");
    assert!(!Meta::read(&current).stay_awake() && sent().is_empty());
    // safe: no prompt; the prefixes
    assert!(is_safe("/stay-awake") && is_safe("/allow-sleep") && is_safe("/STAY-AWAKE") && is_safe("/stay-awake-on") && is_safe("/stay-awake-off"));
    let out = run_for_tool("/stay-awake", &mut session());
    assert!(out.contains("[staying awake]"), "{out}");
    assert!(Meta::read(&current).stay_awake());
    assert_eq!(sent(), [r#"{"type":"meta-changed","starred":false,"stay_awake":true}"#]);
    let (_, out) = run("/stay-awake", &mut session());
    assert!(out.contains("[already staying awake]"), "{out}");
    assert_eq!(sent().len(), 1, "no change, no event");
    run("/allow-sleep", &mut session());
    assert!(!Meta::read(&current).stay_awake());
    assert_eq!(sent().last().unwrap(), r#"{"type":"meta-changed","starred":false,"stay_awake":false}"#);
    let (_, out) = run("/allow-sleep", &mut session());
    assert!(out.contains("[already allowed to sleep]"), "{out}");
    assert_eq!(sent().len(), 2);
    // the star and the flag are kept apart
    run("/star", &mut session());
    run("/stay-awake", &mut session());
    assert_eq!(sent().last().unwrap(), r#"{"type":"meta-changed","starred":true,"stay_awake":true}"#);
}

#[test]
fn a_fresh_agent_whose_folder_is_not_made_yet_has_nothing_to_star() {
    let fx = Fx::new();
    let current = fx.convos().join(STAMP_A);
    assert!(!current.exists());
    conversation::set_current_path(current.clone());
    let (_, out) = run("/star", &mut session());
    assert!(out.contains("[nothing to star yet: send a first message]"), "{out}");
    let (_, out) = run("/unstar", &mut session());
    assert!(out.contains("[nothing to unstar yet: send a first message]"), "{out}");
    assert!(!current.exists(), "no folder made, no error");
}

#[test]
fn a_star_stays_through_the_other_meta_writes_and_shows_in_the_listing() {
    use microharness_convos::meta::Meta;
    let fx = Fx::new();
    let current = fx.convos().join(STAMP_A);
    conversation::set_current_path(current.clone());
    record::create(&current).unwrap();
    run("/star", &mut session());
    conversation::touch(&current); // last-active, a later write
    Meta::update(&current, |m| m.provider = Some("fake".into())).unwrap();
    assert!(Meta::read(&current).starred());
    let listed = conversation::store().list(true);
    let item = listed.iter().find(|e| e.stamp == STAMP_A).expect("listed");
    assert!(item.starred && item.to_json()["starred"] == true, "{:?}", item.to_json());
    run("/unstar", &mut session());
    let listed = conversation::store().list(true);
    let item = listed.iter().find(|e| e.stamp == STAMP_A).expect("listed");
    assert!(!item.starred && item.to_json().get("starred").is_none(), "absent, not false: {:?}", item.to_json());
}

#[test]
fn star_takes_no_argument_and_the_model_may_run_it_unprompted() {
    use microharness_convos::meta::Meta;
    let fx = Fx::new();
    let current = fx.convos().join(STAMP_A);
    conversation::set_current_path(current.clone());
    record::create(&current).unwrap();
    let (_, out) = run("/star somebody", &mut session());
    assert!(out.contains("[usage: /star-on --- no argument"), "{out}");
    assert!(!Meta::read(&current).starred(), "nothing was starred");
    // safe: no prompt, and not queued
    assert!(is_safe("/star") && is_safe("/unstar") && is_safe("/STAR"));
    let out = run_for_tool("/star", &mut session());
    assert!(out.contains("[starred]"), "{out}");
    assert!(Meta::read(&current).starred());
    // an alias keeps `/st` a star beside /stay-awake-on; the old names are whole words, never prefixes;
    // `/s` still switches (not safe)
    assert_eq!(resolve("st", &COMMANDS), Some("star-on"), "an alias keeps /st a star beside /stay-awake-on");
    assert_eq!((resolve("star", &COMMANDS), resolve("unstar", &COMMANDS)), (Some("star-on"), Some("star-off")));
    assert_eq!(resolve("sta", &COMMANDS), None);
    assert_eq!(resolve("stay", &COMMANDS), None);
    assert_eq!(resolve("allow-sleep", &COMMANDS), Some("stay-awake-off"));
    assert_eq!((resolve("al", &COMMANDS), resolve("uns", &COMMANDS)), (None, None));
    assert_eq!((resolve("s", &COMMANDS), resolve("u", &COMMANDS)), (Some("agent"), None));
    assert_eq!(resolve("un", &COMMANDS), None);
    assert!(!is_safe("/s x") && !is_safe("/u x") && !is_safe("/un x"));
}

#[test]
fn rename_convo_keeps_the_name_as_typed_in_the_meta() {
    let fx = Fx::new();
    let current = fx.convos().join(STAMP_A);
    conversation::set_current_path(current.clone());
    record::create(&conversation::current_path()).unwrap();
    run("/rename-convo . Trip plans: Kyoto, 2027!", &mut session());
    let renamed = fx.convos().join(format!("{STAMP_A}-trip-plans-kyoto-2027"));
    assert_eq!(conversation::meta::Meta::read(&renamed).name.as_deref(), Some("Trip plans: Kyoto, 2027!"));
    // the same slug, other capitals: no rename, the name as typed kept
    let (_, out) = run("/rename-convo . TRIP plans, Kyoto 2027", &mut session());
    assert!(out.contains("already named"), "{out}");
    assert_eq!(conversation::meta::Meta::read(&renamed).name.as_deref(), Some("TRIP plans, Kyoto 2027"));
    // a refused name changes nothing
    let (_, out) = run("/rename-convo . !!!", &mut session());
    assert!(out.contains("slugifies to nothing"), "{out}");
    assert_eq!(conversation::meta::Meta::read(&renamed).name.as_deref(), Some("TRIP plans, Kyoto 2027"));
}

#[test]
fn rename_convo_of_the_mail_recipient_leaves_the_recipient_alone() {
    let fx = Fx::new();
    let current = fx.convos().join(STAMP_A);
    conversation::set_current_path(current.clone());
    record::create(&conversation::current_path()).unwrap();
    let bin = tempfile::tempdir().unwrap();
    let program = bin.path().join("fx-macromail");
    std::fs::write(&program, format!("#!/bin/sh\necho \"$@\" > \"{}\"\n", bin.path().join("args.txt").display())).unwrap();
    std::fs::set_permissions(&program, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    conversation::recipient::use_program(&program);
    conversation::recipient::tests::microbox_with(STAMP_A, true);
    let (_, out) = run("/rename-convo . Quick Brown Fox", &mut session());
    // fx-macromail names it by its stamp, which a rename keeps
    assert!(!bin.path().join("args.txt").exists(), "fx-macromail is not called");
    assert!(out.contains("renamed to") && !out.contains("recipient"), "{out}");
}

#[test]
fn test_rename_convo_twice_keeps_the_held_lock_bookkeeping_current() {
    let fx = Fx::new();
    let current = fx.convos().join(STAMP_A);
    conversation::set_current_path(current.clone());
    record::create(&conversation::current_path()).unwrap();
    assert!(conversation::acquire_lock(&current)); // a REAL flock, as launch holds

    let (_, out1) = run("/rename-convo . First Name", &mut session());
    let first = fx.convos().join(format!("{STAMP_A}-first-name"));
    assert_eq!(conversation::held_lock_path(), Some(first.clone()));

    let (_, out2) = run("/rename-convo . Second Name", &mut session());
    let second = fx.convos().join(format!("{STAMP_A}-second-name"));
    assert!(second.exists() && !first.exists());
    assert_eq!(conversation::held_lock_path(), Some(second));
    assert!(out1.contains("renamed to") && out2.contains("renamed to"), "{out1}{out2}");
    assert!(!out2.contains("in use"), "{out2}");
}

#[test]
fn test_rename_convo_syncs_the_tab_title_id() {
    let fx = Fx::new();
    conversation::set_current_path(fx.convos().join(STAMP_B));
    record::create(&conversation::current_path()).unwrap();
    let mut s = session();

    // the sync rides the ConversationChanged event, fired during `run` itself;
    // the tab title's state is the front end's, so the test watches the event
    // stream instead --- recording AROUND each command
    let id_of = |f: &mut dyn FnMut()| -> String {
        events::test_record_on();
        f();
        let lines = events::test_recorded();
        events::test_record_off();
        lines.iter().filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .find_map(|v| v.get("id").and_then(|id| id.as_str().map(str::to_string)))
            .unwrap_or_default()
    };
    // a switch syncs nothing here: the new MICA does, at its start
    assert_eq!(id_of(&mut || { run("/rename-convo . Fancy Name", &mut s); }), "fancy-name");
}

#[test]
fn test_switch_convo_without_argument_lists_conversations() {
    let fx = Fx::new();
    fx.sys_only(STAMP_A);
    fx.sys_only(STAMP_B);
    conversation::set_current_path(fx.convos().join(STAMP_B));
    let mut s = session();
    let (_, out) = run("/switch-convo", &mut s);
    assert!(out.contains("140509") && out.contains("090000 (current)") && !out.contains(STAMP_A), "{out}");
    assert_eq!(conversation::current_path(), fx.convos().join(STAMP_B));
}

#[test]
fn test_switch_convo_with_no_container_re_executes_onto_that_agent_and_leaves_no_marker() {
    let fx = Fx::new();
    let other = fx.convo(STAMP_A, &["old chat"]);
    let current = fx.sys_only(STAMP_B);
    start_at(&current);
    assert!(conversation::acquire_lock(&current));
    crate::ui::viewer::reset(); // no container: MICA re-executes itself
    let (quit, out) = run(&format!("/switch-convo {STAMP_A}"), &mut session());
    assert!(!quit && queued() == Some(other.clone()), "{out}");
    assert_eq!(conversation::current_path(), current, "nothing swaps in place");
    assert!(!lock_is_free(&current) && lock_is_free(&other), "held until the prompt; the new MICA takes the target's");
    let (argv, _) = ecap(re_executed);
    assert!(lock_is_free(&current), "let go before the exec");
    assert!(argv[0].starts_with(&format!("{}=", crate::restart::FLAG)), "{argv:?}");
    let rest = crate::restart::take_handoff(&argv).unwrap();
    assert!(!rest.iter().any(|a| a.starts_with(crate::restart::FLAG)), "{rest:?}");
    assert_eq!(crate::restart::convo_override(), Some(conversation::file_name(&other)));
    assert!(!other.join(crate::restart::MARKER).exists() && !current.join(crate::restart::MARKER).exists(),
            "no marker: the new MICA says nothing of a restart");
    assert_eq!(texts_of(&other).last().unwrap(), "old chat", "untouched");
}

#[test]
fn test_agent_new_with_no_container_re_executes_onto_the_new_agent() {
    let fx = Fx::new();
    let current = fx.convo(STAMP_A, &["mine"]);
    start_at(&current);
    crate::ui::viewer::reset();
    run("/agent-new", &mut session());
    let fresh = queued().expect("a switch to the new agent");
    let (argv, _) = ecap(re_executed);
    crate::restart::take_handoff(&argv).unwrap();
    assert_eq!(crate::restart::convo_override(), Some(conversation::file_name(&fresh)));
    assert!(lock_is_free(&fresh) && !fresh.join(crate::restart::MARKER).exists());
}

#[test]
fn test_switch_convo_refuses_a_conversation_without_segments() {
    let fx = Fx::new();
    let old = fx.convos().join(STAMP_A);
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("conversation.json"), "[]").unwrap();
    let current = fx.sys_only(STAMP_B);
    start_at(&current);
    events::test_record_on();
    let (switched, out) = ecap(|| switch_convo(STAMP_A));
    let lines = events::test_recorded();
    events::test_record_off();
    assert!(!switched);
    assert!(out.contains(&format!("cannot open conversation {STAMP_A}: cannot read")), "{out}");
    assert_eq!(conversation::current_path(), current); // stayed put
    assert!(!lines.iter().any(|l| l.contains("conversation-divider") || l.contains("conversation-changed")), "{lines:?}");
}

#[test]
fn test_convo_list_marks_a_conversation_without_segments_unreadable() {
    let fx = Fx::new();
    let old = fx.convos().join(STAMP_A);
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("conversation.json"), "[]").unwrap();
    conversation::set_current_path(fx.sys_only(STAMP_B));
    let (_, out) = run("/convo", &mut session());
    assert!(out.contains("140509 (unreadable)"), "{out}");
}

#[test]
fn test_switch_convo_by_unique_time_loads_that_file() {
    let fx = Fx::new();
    let other = fx.convo(STAMP_A, &["old chat"]);
    conversation::set_current_path(fx.sys_only(STAMP_B));
    let mut s = session();
    run("/switch-convo 140509", &mut s);
    assert_eq!(queued(), Some(other));
}

#[test]
fn test_switch_convo_by_ambiguous_time_switches_nothing() {
    let fx = Fx::new();
    fx.sys_only("2026-01-03-140509+0100");
    fx.sys_only("2027-02-04-140509+0200");
    let current = fx.sys_only(STAMP_B);
    conversation::set_current_path(current.clone());
    let mut s = session();
    let (_, out) = run("/switch-convo 140509", &mut s);
    assert_eq!(conversation::current_path(), current);
    assert!(out.contains("matches 2 agents"), "{out}");
}

#[test]
fn test_switch_convo_unknown_target_errors() {
    let fx = Fx::new();
    fx.sys_only(STAMP_A);
    let mut s = session();
    conversation::STDERR_SAID.with(|e| e.borrow_mut().clear());
    let (_, out) = run("/switch-convo 2099-01-01-000000+0000", &mut s);
    assert!(out.contains("no agent matching") && out.contains("140509") && !out.contains(STAMP_A), "{out}");
    assert!(conversation::STDERR_SAID.with(|e| e.borrow().is_empty()), "a switch's refusal stays a notice");
    assert!(record::conversation().is_none()); // nothing switched, nothing opened
}

#[test]
fn test_switch_convo_by_the_name_of_a_copy_refuses_naming_both_packages() {
    let _fx = Fx::new();
    let other = conversation::start_new().unwrap();
    handle("/new-convo", &mut session()); // releases `other`, and moves on
    let package = microharness_convos::names::package_of(&other).unwrap().to_path_buf();
    let copy = package.with_file_name(format!("twin{}", microprotocol_util::locations::package_suffix()));
    std::fs::create_dir_all(copy.join("conversation")).unwrap();
    std::fs::copy(microprotocol_util::locations::package_agent_json(&package), microprotocol_util::locations::package_agent_json(&copy)).unwrap();
    std::fs::copy(other.join("meta.json"), copy.join("conversation").join("meta.json")).unwrap();
    conversation::store().rescan();
    let current = conversation::current_path();
    conversation::STDERR_SAID.with(|e| e.borrow_mut().clear());
    let (switched, out) = ecap(|| switch_convo("twin"));
    assert!(!switched && conversation::current_path() == current, "{out}");
    assert!(conversation::STDERR_SAID.with(|e| e.borrow().is_empty()), "a switch's refusal stays a notice");
    assert!(out.contains("won't start") && !out.contains("no agent matching"), "{out}");
    assert!(out.contains(&package.display().to_string()) && out.contains(&copy.display().to_string()), "{out}");
}

// --- the conversation lock, as the commands see it ---------------------------------------

#[test]
fn test_switch_convo_refuses_a_held_conversation() {
    let fx = Fx::new();
    let a = fx.sys_only(STAMP_A);
    let b = fx.sys_only(STAMP_B);
    conversation::set_current_path(a.clone());
    assert!(conversation::acquire_lock(&a));
    let _other = flock_other(&b);
    let (switched, out) = ecap(|| switch_convo(STAMP_B));
    assert!(!switched); // refused: no switch, no messages loaded
    assert!(out.contains("active in another window"), "{out}");
    assert_eq!(conversation::current_path(), a); // stayed put
}

#[test]
fn test_switch_convo_self_keeps_the_lock() {
    let fx = Fx::new();
    let a = fx.sys_only(STAMP_A);
    conversation::set_current_path(a.clone());
    assert!(conversation::acquire_lock(&a));
    let (switched, out) = ecap(|| switch_convo("."));
    assert!(!switched); // nothing to do
    assert!(out.contains("[already in"), "{out}");
    assert_eq!(conversation::held_lock_path(), Some(a)); // still ours, no drop
}

#[test]
fn test_switch_convo_lets_go_of_the_old_lock_at_the_prompt() {
    let fx = Fx::new();
    let a = fx.sys_only(STAMP_A);
    let b = fx.sys_only(STAMP_B);
    conversation::set_current_path(a.clone());
    assert!(conversation::acquire_lock(&a));
    assert!(ecap(|| switch_convo(STAMP_B)).0);
    assert_eq!(conversation::held_lock_path(), Some(a.clone()), "held until the prompt");
    assert_eq!(queued(), Some(b.clone()));
    ecap(re_executed);
    assert!(lock_is_free(&a) && lock_is_free(&b)); // the new MICA takes B's
}

#[test]
fn test_new_convo_moves_the_lock_to_the_fresh_conversation() {
    let fx = Fx::new();
    let old = fx.env.root.join("old");
    assert!(conversation::acquire_lock(&old));
    ecap(new_convo);
    assert_eq!(conversation::held_lock_path(), Some(conversation::current_path())); // the fresh one is ours
    assert!(lock_is_free(&old)); // and the old one is free again
}

#[test]
fn test_delete_convo_of_a_held_other_conversation_is_allowed() {
    let fx = Fx::new();
    let a = fx.sys_only(STAMP_A);
    let b = fx.sys_only(STAMP_B);
    conversation::set_current_path(a.clone());
    assert!(conversation::acquire_lock(&a));
    let (deleted_other, _) = ecap(|| delete_convo(STAMP_B));
    assert!(!deleted_other && !b.exists()); // unlocked: deletable from here
    let (deleted_current, _) = ecap(|| delete_convo("."));
    assert!(deleted_current); // the current one: reset to a fresh convo
    assert!(!a.exists());
}

#[test]
fn test_rename_convo_refuses_a_held_conversation() {
    let fx = Fx::new();
    let a = fx.sys_only(STAMP_A);
    let held = flock_other(&a);
    let (_, out) = ecap(|| rename_convo(&format!("{STAMP_A} new name")));
    drop(held);
    assert!(out.contains("active in another window") && out.contains("rename refused"), "{out}");
    assert!(!fx.convos().join(format!("{STAMP_A}-new-name")).exists());
}

#[test]
fn test_delete_convo_refuses_a_conversation_another_session_holds() {
    let fx = Fx::new();
    let a = fx.sys_only(STAMP_A);
    let held = flock_other(&a);
    let (deleted, out) = ecap(|| delete_convo(STAMP_A));
    drop(held);
    assert!(!deleted);
    assert!(out.contains("delete refused"), "{out}");
    assert!(a.exists());
}

#[test]
fn test_rename_convo_of_the_current_held_conversation_is_allowed() {
    let fx = Fx::new();
    let a = fx.sys_only(STAMP_A);
    conversation::set_current_path(a.clone());
    assert!(conversation::acquire_lock(&a));
    let (_, out) = ecap(|| rename_convo(&format!("{STAMP_A} new name")));
    assert!(out.contains("renamed to"), "{out}");
    assert!(fx.convos().join(format!("{STAMP_A}-new-name")).is_dir());
}

// --- the provider commands move the session line -------------------------------------------

/// a two-provider world: 'pin-a' (the chain default) and 'pin-b' (what a
/// conversation pins), both keyed unless `keyless_b`
pub(crate) fn pin_world(keyless_b: bool) -> Fx {
    Fx::with(|env| {
        let url = env.model.url("openai");
        env.write_global_config(&env.default_global_config().replacen("provider = \"fake\"", "provider = \"pin-a\"", 1)
            .replacen("[inference.providers.fake]", &format!(
                "[inference.providers.pin-a]\nprotocol = \"openai-chat-completions\"\napi-url = \"{url}\"\nmodel = \"pin-a-model\"\n\
                 [inference.providers.pin-b]\nprotocol = \"openai-chat-completions\"\napi-url = \"{url}\"\nmodel = \"pin-b-model\"\n\
                 [inference.providers.fake]"), 1));
        let b_key = if keyless_b { "" } else { "[inference.providers.pin-b]\napi-key = \"k-b\"\n" };
        env.write("xdg/fx-agents/secrets/credentials.toml",
                  &format!("[inference.providers.pin-a]\napi-key = \"k-a\"\n{b_key}"));
    })
}

#[test]
fn test_provider_switch_moves_the_session_line() {
    let _fx = pin_world(false);
    let mut s = session();
    run("/provider pin-b", &mut s);
    assert!(crate::cores::link::session_line(crate::cores::Core::Micro).contains("provider pin-b")); // the session line follows the rebind
}

/// a front end that counts the y/Ns it is asked, and answers none
struct Asking {
    asked: std::sync::atomic::AtomicUsize,
}

impl microharness_events::events::Frontend for Asking {
    fn event(&self, _event: microharness_events::events::Event) {}

    fn prompt(&self, _p: i64, _c: &str, _pr: &str, _d: Option<std::time::Instant>) -> Result<microharness_events::gates::Prompted,
                                                                                           microharness_events::gates::GateEnd> {
        Err(microharness_events::gates::GateEnd::Eof)
    }

    fn approve(&self, _command: &str, _detail: &str, _host: Option<&str>, _five_minutes: bool) -> Result<String, microharness_events::gates::GateEnd> {
        self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Err(microharness_events::gates::GateEnd::Eof)
    }

    fn approve_choices(&self, _command: &str, _detail: &str, _choices: &[microprotocol::limits::Choice], _default: &str)
                       -> Result<String, microharness_events::gates::GateEnd> {
        self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Err(microharness_events::gates::GateEnd::Eof)
    }

    fn reply(&self, _request: &str) -> Result<String, microharness_events::gates::GateEnd> {
        Err(microharness_events::gates::GateEnd::Eof)
    }

    fn shell(&self, _command: &str, _shared: bool) -> Result<microharness_events::events::ShellOut, microharness_events::gates::GateEnd> {
        Err(microharness_events::gates::GateEnd::Eof)
    }
}

#[test]
fn a_sent_provider_line_runs_as_typed_with_no_y_n() {
    let _fx = pin_world(false);
    let front: &'static Asking = Box::leak(Box::new(Asking { asked: std::sync::atomic::AtomicUsize::new(0) }));
    microharness_events::events::set_frontend(front);
    let mut s = session();
    crate::agent_command::announce("/provider pin-b", "miha/2026-01-01-000000+1100"); // as the loop does, before it runs
    handle("/provider pin-b", &mut s);
    assert_eq!(front.asked.load(std::sync::atomic::Ordering::SeqCst), 0, "no y/N");
    assert!(crate::cores::link::session_line(crate::cores::Core::Micro).contains("provider pin-b"));
}

#[test]
fn test_clear_provider_moves_the_session_line() {
    let _fx = pin_world(false);
    config::inference::override_provider("pin-b").unwrap();
    system_prompt::rebuild();
    let mut s = session();
    run("/clear-provider", &mut s);
    assert!(crate::cores::link::session_line(crate::cores::Core::Micro).contains("provider pin-a"));
}

// --- /rename-convo ------------------------------------------------------------------------

#[test]
fn test_rename_convo_bare_lists_conversations() {
    let fx = Fx::new();
    fx.sys_only(STAMP_A);
    conversation::set_current_path(fx.sys_only(STAMP_B));
    let (_, out) = run("/rename-convo", &mut session());
    assert!(out.contains("agents:"));
    assert!(out.contains("  140509"), "{out}");
    assert!(out.contains("  090000 (current)"), "{out}");
    assert!(!out.contains("usage"), "{out}");
}

#[test]
fn test_rename_convo_target_without_name_shows_usage() {
    let fx = Fx::new();
    let path = fx.sys_only(STAMP_A);
    let (_, out) = run(&format!("/rename-convo {STAMP_A}"), &mut session());
    assert!(out.contains("[usage: /agent-rename <target> <new name>"), "{out}");
    assert!(out.contains(&format!("'{STAMP_A}'"))); // the target echoes back
    assert!(path.exists()); // nothing was renamed
}

#[test]
fn test_rename_convo_dot_targets_current() {
    let fx = Fx::new();
    let current = fx.convo(STAMP_A, &["kept"]);
    conversation::set_current_path(current);
    let renamed = fx.convos().join(format!("{STAMP_A}-quick-brown-fox"));
    let (_, out) = run("/rename-convo . Quick Brown Fox", &mut session());
    assert_eq!(conversation::current_path(), renamed);
    assert_eq!(texts_of(&renamed).last().unwrap(), "kept");
    assert!(out.contains("renamed to"), "{out}");
}

#[test]
fn test_delete_convo_dot_deletes_current_and_resets() {
    let fx = Fx::new();
    let current = fx.convo(STAMP_A, &["old chat"]);
    conversation::set_current_path(current.clone());
    let mut s = session();
    let (_, out) = run("/delete-convo .", &mut s);
    assert!(!current.exists());
    assert_ne!(conversation::current_path(), current); // a brand-new conversation, like /new-convo
    assert!(segment::segments_dir(&conversation::current_path()).is_dir());
    assert_eq!(texts(), Vec::<String>::new());
    assert!(out.contains("to the Bin") && out.contains("new agent"), "{out}");
}

#[test]
fn test_switch_convo_dot_stays_put() {
    let fx = Fx::new();
    let current = fx.convo(STAMP_A, &["same one"]);
    conversation::set_current_path(current.clone());
    let mut s = session();
    let (_, out) = run("/switch-convo .", &mut s);
    assert_eq!(conversation::current_path(), current);
    assert!(out.contains("[already in"), "{out}");
    assert_eq!(texts_of(&current).last().unwrap(), "same one");
}

#[test]
fn test_rename_convo_appends_slug() {
    let fx = Fx::new();
    let path = fx.convo(STAMP_A, &["old chat"]);
    let renamed = fx.convos().join(format!("{STAMP_A}-quick-brown-fox"));
    let (_, out) = run("/rename-convo 140509 Quick Brown Fox!", &mut session());
    assert!(renamed.exists() && !path.exists());
    assert_eq!(texts_of(&renamed).last().unwrap(), "old chat");
    assert!(out.contains("renamed to"), "{out}");
}

#[test]
fn test_rename_convo_updates_current_path() {
    let fx = Fx::new();
    conversation::set_current_path(fx.sys_only(STAMP_A));
    run(&format!("/rename-convo {STAMP_A} Quick Brown Fox"), &mut session());
    assert_eq!(conversation::current_path(), fx.convos().join(format!("{STAMP_A}-quick-brown-fox")));
}

#[test]
fn test_rename_convo_keeps_stamp_reachable() {
    let fx = Fx::new();
    let path = fx.convo(STAMP_A, &["kept"]);
    let renamed = fx.convos().join(format!("{STAMP_A}-quick-brown-fox"));
    let mut s = session();
    run(&format!("/rename-convo {STAMP_A} Quick Brown Fox"), &mut s);
    run(&format!("/switch-convo {STAMP_A}"), &mut s);
    // the switch is queued to the renamed agent (a new MICA opens it)
    assert_eq!(crate::switch::queued_for_tests(), Some(renamed.clone()));
    crate::switch::reset();
    assert!(!path.exists() && renamed.exists());
}

#[test]
fn test_rename_convo_time_still_matches_after_rename() {
    let fx = Fx::new();
    fx.sys_only(STAMP_A);
    let mut s = session();
    run(&format!("/rename-convo {STAMP_A} Quick Brown Fox"), &mut s);
    run("/switch-convo 140509", &mut s);
    assert_eq!(crate::switch::queued_for_tests(), Some(fx.convos().join(format!("{STAMP_A}-quick-brown-fox"))));
    crate::switch::reset();
}

#[test]
fn test_rename_convo_slug_replaces_old_slug() {
    let fx = Fx::new();
    fx.sys_only(STAMP_A);
    let mut s = session();
    run(&format!("/rename-convo {STAMP_A} Quick Brown Fox"), &mut s);
    let (_, out) = run("/rename-convo quick-brown-fox Second Name", &mut s);
    assert!(fx.convos().join(format!("{STAMP_A}-second-name")).exists());
    assert!(!fx.convos().join(format!("{STAMP_A}-quick-brown-fox")).exists());
    assert!(out.contains("renamed to"), "{out}");
}

#[test]
fn test_rename_convo_switch_by_new_slug() {
    let fx = Fx::new();
    fx.convo(STAMP_A, &["found by slug"]);
    conversation::set_current_path(fx.sys_only(STAMP_B));
    let mut s = session();
    run(&format!("/rename-convo {STAMP_A} Quick Brown Fox"), &mut s);
    run("/switch-convo quick-brown-fox", &mut s);
    assert_eq!(queued(), Some(fx.convos().join(format!("{STAMP_A}-quick-brown-fox"))));
}

#[test]
fn test_rename_convo_usage_and_empty_slug_and_clash() {
    let fx = Fx::new();
    fx.sys_only(STAMP_A);
    let current = fx.sys_only(STAMP_B);
    conversation::set_current_path(current.clone());
    let mut s = session();
    let mut cmd = |line: &str| run(line, &mut s).1;

    assert!(cmd("/rename-convo").contains("agents:"));
    assert!(cmd(&format!("/rename-convo {STAMP_B}")).contains("usage:"));
    assert!(cmd(&format!("/rename-convo {STAMP_A} !!!")).contains("slugifies to nothing"));
    assert!(cmd("/rename-convo nothing-matches Name").contains("no agent matching"));

    let target = fx.convos().join(format!("{STAMP_A}-taken-name"));
    std::fs::create_dir(&target).unwrap();
    let clash = fx.convos().join(format!("{STAMP_A}-taken"));
    std::fs::create_dir(&clash).unwrap();
    assert!(cmd("/rename-convo taken-name Taken").contains("is taken by")); // the slug clash, not the file clash
    assert!(target.exists());

    // names are unique across conversations
    std::fs::create_dir(fx.convos().join(format!("{STAMP_B}-quick-brown-fox"))).unwrap();
    let out = cmd("/rename-convo taken-name Quick Brown Fox");
    assert!(out.contains("is taken by") && out.contains("rename that one first"), "{out}");
    assert!(!fx.convos().join(format!("{STAMP_A}-quick-brown-fox")).exists());

    // the holder of a name can free it by renaming away first
    cmd("/rename-convo quick-brown-fox Something Else");
    assert!(cmd("/rename-convo taken-name Quick Brown Fox").contains("renamed to"));
    assert!(fx.convos().join(format!("{STAMP_A}-quick-brown-fox")).exists());

    assert_eq!(conversation::current_path(), current);
    assert!(clash.exists()); // the old clash, untouched throughout
}

#[test]
fn test_rename_convo_ambiguous_target_errors() {
    let fx = Fx::new();
    fx.sys_only("2026-01-03-140509+0100");
    fx.sys_only("2027-02-04-140509+0200");
    let (_, out) = run("/rename-convo 140509 Name", &mut session());
    assert!(out.contains("matches 2 agents"), "{out}");
}

#[test]
fn test_delete_convo_by_slug_deletes_that_file() {
    let fx = Fx::new();
    let other = fx.sys_only(STAMP_A);
    let current = fx.sys_only(STAMP_B);
    conversation::set_current_path(current.clone());
    let mut s = session();
    run(&format!("/rename-convo {STAMP_A} Quick Brown Fox"), &mut s);
    let (_, out) = run("/delete-convo quick-brown-fox", &mut s);
    assert!(!other.exists() && !fx.convos().join(format!("{STAMP_A}-quick-brown-fox")).exists());
    assert!(current.exists());
    assert!(out.contains("[moved quick-brown-fox to the Bin]"), "{out}");
    assert!(fx.env.root.join("Bin").join(format!("{STAMP_A}-quick-brown-fox")).join("meta.json").exists(), "in the Bin, whole");
}

/// every entry the audit log at `dir` holds, oldest first
fn audit_entries(dir: &Path) -> Vec<Value> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "jsonl")).collect();
    files.sort();
    files.iter().flat_map(|f| std::fs::read_to_string(f).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect::<Vec<Value>>()).collect()
}

#[test]
fn test_delete_convo_writes_an_agent_deleted_entry_naming_the_agent_deleted() {
    let fx = Fx::new();
    let other = fx.convo(STAMP_A, &["hello"]);
    let current = fx.sys_only(STAMP_B);
    conversation::set_current_path(current);
    let segments = std::fs::read_dir(other.join("segments")).unwrap().count();
    assert!(segments > 0);
    let log = tempfile::tempdir().unwrap();
    microharness_events::audit::use_dir(Some(log.path().to_path_buf()));
    run(&format!("/delete-convo {STAMP_A}"), &mut session());
    microharness_events::audit::use_dir(None);
    assert!(!other.exists());
    let all = audit_entries(log.path());
    assert_eq!(all.len(), 1, "{all:?}");
    let entry = &all[0];
    assert_eq!((entry["kind"].as_str(), entry["event"].as_str(), entry["by"].as_str()), (Some("agent"), Some("deleted"), Some(microprotocol::agents::STARTER_FELIX)));
    assert_eq!((entry["conversation"].as_str(), entry["segments"].as_u64()), (Some(STAMP_A), Some(segments as u64)), "the deleted agent's, not the session's");
}

// --- the slash commands at the prompt ------------------------------------------------------

#[test]
fn test_main_unknown_slash_command_errors_and_continues() {
    let _fx = Fx::new();
    let (quit, out) = run("/frobnicate", &mut session());
    assert!(!quit);
    assert!(out.contains("unknown command '/frobnicate'"), "{out}");
}

#[test]
fn test_delete_convo_without_argument_lists_conversations() {
    let fx = Fx::new();
    fx.sys_only(STAMP_A);
    fx.sys_only(STAMP_B);
    conversation::set_current_path(fx.convos().join(STAMP_B));
    let mut s = session();
    let (_, out) = run("/delete-convo", &mut s);
    assert!(out.contains("140509") && out.contains("090000 (current)"), "{out}");
    assert!(fx.convos().join(STAMP_A).exists());
}

#[test]
fn test_delete_convo_by_full_stem_deletes_that_file() {
    let fx = Fx::new();
    let other = fx.sys_only(STAMP_A);
    let current = fx.sys_only(STAMP_B);
    conversation::set_current_path(current.clone());
    let mut s = session();
    let (_, out) = run(&format!("/delete-convo {STAMP_A}"), &mut s);
    assert!(!other.exists() && current.exists());
    assert!(out.contains("to the Bin"), "{out}");
    assert_eq!(conversation::current_path(), current); // deleting another convo keeps this session
}

#[test]
fn test_delete_convo_by_unique_time_deletes_that_file() {
    let fx = Fx::new();
    let other = fx.sys_only(STAMP_A);
    let current = fx.sys_only(STAMP_B);
    conversation::set_current_path(current.clone());
    let (_, out) = run("/delete-convo 140509", &mut session());
    assert!(!other.exists() && current.exists());
    assert!(out.contains("to the Bin"), "{out}");
}

#[test]
fn test_delete_convo_by_ambiguous_time_deletes_nothing() {
    let fx = Fx::new();
    let dup_a = fx.sys_only("2026-01-03-140509+0100");
    let dup_b = fx.sys_only("2027-02-04-140509+0200");
    let mut s = session();
    let (_, out) = run("/delete-convo 140509", &mut s);
    assert!(dup_a.exists() && dup_b.exists());
    assert!(out.contains("matches 2 agents"), "{out}");
}

#[test]
fn test_delete_convo_unknown_target_errors() {
    let fx = Fx::new();
    fx.sys_only(STAMP_A);
    let (_, out) = run("/delete-convo 2099-01-01-000000+0000", &mut session());
    assert!(out.contains("no agent matching") && out.contains("140509"), "{out}");
    assert!(fx.convos().join(STAMP_A).exists());
}

#[test]
fn test_delete_convo_current_resets_messages() {
    let fx = Fx::new();
    let current = fx.convo(STAMP_A, &["old chat"]);
    conversation::set_current_path(current.clone());
    let mut s = session();
    let (_, out) = run(&format!("/delete-convo {STAMP_A}"), &mut s);
    assert!(!current.exists());
    assert_ne!(conversation::current_path(), current);
    assert!(segment::segments_dir(&conversation::current_path()).is_dir());
    assert_eq!(texts(), Vec::<String>::new());
    assert!(out.contains("to the Bin") && out.contains("new agent"), "{out}");
}

// --- /version, /provider, /clear-provider -----------------------------------------

#[test]
fn test_slash_version_prints_the_running_version() {
    let _fx = Fx::new();
    let (quit, out) = run("/version", &mut session());
    assert!(!quit);
    assert!(out.contains(&format!("fx-microharness v{}", microharness_config::VERSION)), "{out}");
}

#[test]
fn test_is_slash_command() {
    for (line, command) in [("/quit", true), ("/provider anth", true), ("/", true),
                            ("/Users/alice/x.py explain this", false), ("/tmp/out.log", false), ("hello /quit", false)] {
        assert_eq!(is_command(line), command, "{line}");
    }
}

// --- the remaining branches -----------------------------------------------------------------

#[test]
fn test_delete_conversation_reports_rmtree_failure() {
    // the target vanished under us (the OS refuses the delete): reported, nothing reset
    let fx = Fx::new();
    let gone = fx.convos().join("2026-01-03-140509+0100-x");
    std::fs::create_dir_all(fx.convos()).unwrap();
    conversation::set_current_path(gone);
    let (deleted, out) = ecap(|| delete_convo("."));
    assert!(!deleted);
    assert!(out.contains("delete failed"), "{out}");
}

#[test]
fn test_rename_convo_error_branches() {
    let fx = Fx::new();
    std::fs::create_dir_all(fx.convos()).unwrap();
    // no stamp
    let unstamped = fx.convos().join("no-stamp-here");
    std::fs::create_dir(&unstamped).unwrap();
    conversation::set_current_path(unstamped);
    assert!(ecap(|| rename_convo(". anything")).1.contains("has no timestamp stamp"));

    // already named
    let stamped = fx.sys_only("2026-01-03-140509+1100-same");
    conversation::set_current_path(stamped);
    assert!(ecap(|| rename_convo(". same")).1.contains("already named"));
    // `current` names the same agent as `.`
    assert!(ecap(|| rename_convo("current same")).1.contains("already named"));

    // slug taken by another conversation
    let keep = fx.sys_only("2026-01-03-140509+1100-keep");
    fx.sys_only("2026-01-04-140509+1100-taken");
    conversation::set_current_path(keep);
    assert!(ecap(|| rename_convo(". taken")).1.contains("is taken by"));

    // destination exists (a stray file, not a conversation)
    std::fs::write(fx.convos().join("2026-01-03-140509+1100-dest"), "").unwrap();
    assert!(ecap(|| rename_convo(". dest")).1.contains("already exists"));

    // rename refused by the OS (the source is not there)
    conversation::set_current_path(fx.convos().join("2026-01-03-140509+1100-src"));
    assert!(ecap(|| rename_convo(". other")).1.contains("rename failed"));
}

#[test]
fn test_bare_slash_lists_the_commands() {
    let _fx = Fx::new();
    let (quit, out) = run("/", &mut session());
    assert!(!quit);
    assert!(out.contains("slash commands:") && out.contains("  /remember"), "{out}");
    assert!(out.lines().any(|l| l.trim_end() == "  /agent") && !out.contains("  /agents") && !out.contains("  /convo"), "{out}");
}

#[test]
fn test_convo_bare_lists_and_marks_current() {
    let fx = Fx::new();
    let a = fx.sys_only(STAMP_A);
    fx.sys_only(STAMP_B);
    conversation::set_current_path(a);
    let (quit, out) = run("/convo", &mut session());
    assert!(!quit);
    assert!(out.contains("agents:") && out.contains("140509 (current)"), "{out}");
}

#[test]
fn test_convo_switch_by_slug_and_the_old_name_agree() {
    let fx = Fx::new();
    let target = fx.sys_only(&format!("{STAMP_A}-keep")); // the slug lives in the dir name
    fx.sys_only(STAMP_B);
    conversation::set_current_path(fx.convos().join(STAMP_B));
    let mut s = session();
    let (quit, out) = run("/convo keep", &mut s); // slug of STAMP_A
    assert!(!quit);
    assert_eq!(queued(), Some(target.clone()));
    crate::switch::reset();
    let mut s = session();
    let (quit, out2) = run("/switch-convo keep", &mut s);
    assert!(!quit);
    assert_eq!(out2, out);
    assert_eq!(queued(), Some(target));
}

#[test]
fn test_convo_new_starts_fresh() {
    let fx = Fx::new();
    fx.sys_only(STAMP_A);
    let mut s = session();
    let (quit, out) = run("/convo new", &mut s);
    assert!(!quit);
    assert!(out.contains("[new agent:"), "{out}");
    assert_eq!(queued(), Some(conversation::current_path()));
}

#[test]
fn test_convo_rename_and_delete_mirror_the_long_forms() {
    let fx = Fx::new();
    let a = fx.sys_only(STAMP_A);
    conversation::set_current_path(a.clone());
    let (quit, out) = run("/convo rename . doodle", &mut session());
    assert!(!quit);
    assert!(out.contains("renamed to"), "{out}");
    let renamed = a.with_file_name(format!("{STAMP_A}-doodle"));
    assert!(renamed.is_dir());
    let (quit, out) = run("/convo delete doodle", &mut session());
    assert!(!quit);
    assert!(out.contains("to the Bin"), "{out}");
    assert!(!renamed.exists());
}

#[test]
fn test_tool_slash_runner_queues_convo_switch_forms() {
    let fx = Fx::new();
    fx.sys_only(STAMP_A);
    let queued = run_for_tool("/convo keep", &mut session());
    assert!(queued.contains("queued"), "{queued}");
    let queued = run_for_tool("/convo new", &mut session());
    assert!(queued.contains("queued"), "{queued}");
    // the bare and list forms run at once
    let result = run_for_tool("/convo", &mut session());
    assert!(result.contains("agents:"), "{result}");
    let result = run_for_tool("/convo switch", &mut session());
    assert!(result.contains("agents:"), "{result}");
    crate::ui::slash_commands::DEFERRED.lock().expect("deferred lock").clear();
}

// --- the slash tools' executor -------------------------------------------------------------

#[test]
fn test_tool_slash_runner_executes_the_typed_path_and_captures() {
    let _fx = Fx::new();
    let (result, echoed) = ecap(|| run_for_tool("/version", &mut session()));
    assert!(result.contains(&format!("fx-microharness v{}", microharness_config::VERSION)), "{result}");
    assert!(!result.contains("\x1b[")); // de-coloured
    assert!(echoed.is_empty(), "{echoed}"); // captured, not echoed
}

#[test]
fn test_tool_slash_runner_unknown_command_is_data() {
    let _fx = Fx::new();
    let result = run_for_tool("/no-such-command", &mut session());
    assert!(result.contains("ERROR") && result.contains("no-such-command"), "{result}");
}

#[test]
fn test_tool_slash_runner_queues_the_repointing_commands() {
    let _fx = Fx::new();
    for line in [format!("/switch-convo {STAMP_A}"), "/new-convo".into(), "/n".into(), "/delete-convo .".into()] {
        reset();
        let mut s = session();
        let result = run_for_tool(&line, &mut s);
        assert!(result.starts_with("queued:"), "{result}");
        assert_eq!(*DEFERRED.lock().unwrap(), vec![line.clone()]);
    }
    reset();
}

#[test]
fn test_tool_slash_runner_bare_listing_runs_at_once() {
    let fx = Fx::new();
    fx.sys_only(STAMP_A);
    conversation::set_current_path(fx.convos().join(STAMP_B));
    for line in ["/switch-convo", "/delete-convo"] {
        assert!(run_for_tool(line, &mut session()).contains("140509"));
        assert!(DEFERRED.lock().unwrap().is_empty());
    }
}

#[test]
fn test_run_deferred_with_nothing_queued_is_a_no_op() {
    let _fx = Fx::new();
    assert!(!run_deferred(&mut session()));
}

#[test]
fn test_run_deferred_runs_the_queue_once() {
    // the seam half of test_turn_runs_a_queued_switch_after_saving_and_ends
    let fx = Fx::new();
    fx.convo(STAMP_A, &["from the other conversation"]);
    conversation::set_current_path(fx.sys_only(STAMP_B));
    let mut s = session();
    assert!(run_for_tool(&format!("/switch-convo {STAMP_A}"), &mut s).starts_with("queued:"));
    let (ran, _) = ecap(|| run_deferred(&mut s));
    assert!(ran);
    assert_eq!(queued(), Some(fx.convos().join(STAMP_A)));
    assert_eq!(conversation::current_path(), fx.convos().join(STAMP_B), "the new MICA opens it");
    assert!(!run_deferred(&mut s)); // drained
}

#[test]
fn a_role_the_agent_called_owes_the_next_turn_once_and_nothing_else_does() {
    // 113638: the deferred /role ends the turn and nothing started the next one
    let _fx = Fx::new();
    let mut s = session();
    assert!(!take_carry_on(), "nothing queued, nothing owed");
    assert!(run_for_tool("/role other", &mut s).starts_with("queued:"));
    assert!(!take_carry_on(), "queued only: the role has not run yet");
    let (ran, _) = ecap(|| run_deferred(&mut s));
    assert!(ran);
    assert!(take_carry_on(), "the role ran and ended the turn: the next one is owed");
    assert!(!take_carry_on(), "once");
}

#[test]
fn the_deferred_commands_that_leave_work_in_hand_carry_on_and_the_others_do_not() {
    // 041856: compact, emergency and a provider, model or tier switch stalled like /role did
    for line in ["/role other", "/context-compact", "/emergency-on", "/emergency-off", "/provider claude", "/model opus", "/tier large"] {
        assert!(carries_on(line).is_some(), "{line} carries on");
    }
    for line in ["/context-clear", "/agent-new", "/agent other", "/agent-delete x", "/agent-restart", "/version", "plain words"] {
        assert!(carries_on(line).is_none(), "{line} does not");
    }
}

#[test]
fn a_role_that_ended_the_agent_owes_no_next_turn() {
    let _fx = Fx::new();
    let mut s = session();
    assert!(run_for_tool("/role other", &mut s).starts_with("queued:"));
    let (ran, _) = ecap(|| run_deferred(&mut s));
    assert!(ran);
    *ENDING.lock().unwrap() = Some("stamp".into());
    assert!(!take_carry_on());
}

#[test]
fn test_tool_slash_runner_refuses_nothing_on_an_empty_output() {
    let _fx = Fx::new();
    assert!(!run_for_tool("/version", &mut session()).is_empty());
}

// --- /remember -----------------------------------------------------------------------

fn memory_file() -> PathBuf {
    config::cfg().microspace_dotdir.join(MEMORY_FILE)
}

#[test]
fn test_remember_appends_a_dated_entry_to_the_microspace_memory() {
    let _fx = Fx::new();
    let (_, out) = run("/remember always run the odd-indexed tests first", &mut session());
    let text = std::fs::read_to_string(memory_file()).unwrap();
    let entry = text.strip_prefix("# Memory\n\n- ").expect(&text);
    let (date, rest) = entry.split_at(10);
    assert!(date.bytes().enumerate().all(|(i, b)| if i == 4 || i == 7 { b == b'-' } else { b.is_ascii_digit() }), "{date}");
    assert_eq!(rest, ": always run the odd-indexed tests first\n");
    assert!(out.contains("remembered"), "{out}");
}

#[test]
fn test_remember_writes_the_header_once() {
    let _fx = Fx::new();
    let mut s = session();
    let out = run("/remember first", &mut s).1 + &run("/remember second", &mut s).1;
    let text = std::fs::read_to_string(memory_file()).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "# Memory");
    assert_eq!(lines.len(), 4);
    assert!(lines[2].ends_with(": first") && lines[3].ends_with(": second"));
    assert_eq!(lines[2][..2], lines[3][..2]); // both dated, one format
    assert_eq!(out.matches("remembered").count(), 2);
}

#[test]
fn test_remember_with_no_text_prints_usage() {
    let _fx = Fx::new();
    let (_, out) = run("/remember", &mut session());
    assert!(out.contains("usage:"), "{out}");
    assert!(!memory_file().exists());
}

#[test]
fn test_remember_survives_an_unwritable_dotdir() {
    let _fx = Fx::new();
    std::fs::create_dir_all(memory_file()).unwrap(); // a directory where the file goes
    let (_, out) = run("/remember doomed", &mut session());
    assert!(out.contains("[ERROR: could not write"), "{out}");
}

#[test]
fn test_remember_is_a_listed_slash_command() {
    assert!(COMMANDS.contains(&"remember"));
}

#[test]
fn test_quit_synonyms_say_bye() {
    let _fx = Fx::new();
    for word in ["/quit", "/exit", "/bye", "/goodbye", "/q"] {
        crate::tools::set_slash_live(true);
        let (quit, out) = run(word, &mut session());
        assert!(quit && out.contains("Bye"), "{word}: {out}");
    }
}

// --- unit cases ------------------------------------------------------------

#[test]
fn resolution() {
    assert_eq!(resolve("q", &COMMANDS), Some("quit"));
    assert_eq!(resolve("re", &COMMANDS), None, "remember and resume-start both start with it");
    assert_eq!(resolve("res", &COMMANDS), Some("resume-start"));
    assert_eq!(resolve("rem", &COMMANDS), Some("remember"));
    assert_eq!(resolve("reme", &COMMANDS), Some("remember"));
    assert_eq!(resolve("exit", &COMMANDS), Some("exit"));
    assert!(is_command("/quit"));
    assert!(!is_command("/Users/alice/x.py explain"));
    assert!(is_command("/"));
}

#[test]
fn convo_subcommand_forms() {
    // forms that would move the conversation under a running turn queue;
    // listing and bare forms run at once
    assert!(!convo_repoints(&[]));
    assert!(convo_repoints(&["new"]));
    assert!(!convo_repoints(&["switch"]));
    assert!(convo_repoints(&["switch", "2026-01-02-140509+1100-abcd"]));
    assert!(!convo_repoints(&["delete"]));
    assert!(convo_repoints(&["delete", "2026-01-02-140509+1100-abcd"]));
    assert!(!convo_repoints(&["rename"]));
    assert!(convo_repoints(&["rename", "2026-01-02-140509+1100-abcd", "doodle"]));
    assert!(convo_repoints(&["2026-01-02-140509+1100-abcd"]));
    assert!(!convo_repoints(&[]));
}

// --- /delete-convo under a harness that ends the session ----------------------------------

/// the harness line, offering `features`
fn under_harness(features: &[&str]) {
    crate::ui::viewer::heard(microprotocol::ui_events::Request::Harness {
        features: features.iter().map(|f| f.to_string()).collect(), version: "0.18.0".into(),
        fenced_links: vec![] });
}

/// the `conversation-deleted` events recorded so far
fn deleted_events() -> Vec<String> {
    microharness_events::events::test_recorded().into_iter().filter(|l| l.contains(r#""type":"conversation-deleted""#)).collect()
}

#[test]
fn deleting_the_current_conversation_under_a_harness_that_offers_it_ends_the_session() {
    let fx = Fx::new();
    let current = fx.convo(STAMP_A, &["old chat"]);
    start_at(&current);
    under_harness(&["viewer", HARNESS_FEATURE_CONVERSATION_DELETED]);
    microharness_events::events::test_record_on();
    let (quit, out) = run("/delete-convo .", &mut session());
    assert!(!quit && !current.exists(), "{out}");
    assert!(out.contains("to the Bin") && !out.contains("new agent"), "no fresh conversation: {out}");
    assert!(conversation::paths().is_empty(), "nothing was started");
    assert!(deleted_events().is_empty(), "the prompt loop sends it, last");
    assert_eq!(ending(), Some(0));
    assert_eq!(deleted_events(), [format!(r#"{{"type":"conversation-deleted","conversation":"{STAMP_A}"}}"#)]);
    assert_eq!(ending(), None, "once");
    microharness_events::events::test_record_off();
}

#[test]
fn without_the_feature_deleting_the_current_conversation_starts_a_fresh_one() {
    for features in [None, Some(&["viewer"][..])] {
        let fx = Fx::new();
        let current = fx.convo(STAMP_A, &["old chat"]);
        start_at(&current);
        if let Some(features) = features {
            under_harness(features); // a harness from before the feature
        }
        microharness_events::events::test_record_on();
        let (_, out) = run("/delete-convo .", &mut session());
        assert!(!current.exists() && out.contains("new agent"), "{features:?}: {out}");
        assert_eq!(ending(), None, "{features:?}");
        assert!(deleted_events().is_empty(), "{features:?}");
        microharness_events::events::test_record_off();
    }
}

#[test]
fn deleting_another_conversation_under_the_harness_ends_nothing() {
    let fx = Fx::new();
    let current = fx.convo(STAMP_A, &["mine"]);
    let other = fx.convo(STAMP_B, &["other"]);
    start_at(&current);
    under_harness(&[HARNESS_FEATURE_CONVERSATION_DELETED]);
    microharness_events::events::test_record_on();
    let (_, out) = run(&format!("/delete-convo {STAMP_B}"), &mut session());
    assert!(!other.exists() && current.exists(), "{out}");
    assert_eq!(conversation::current_path(), current);
    assert_eq!(ending(), None);
    assert!(deleted_events().is_empty());
    microharness_events::events::test_record_off();
}

#[test]
fn an_agent_s_queued_delete_ends_the_session_and_runs_nothing_after_it() {
    let fx = Fx::new();
    let current = fx.convo(STAMP_A, &["old chat"]);
    start_at(&current);
    under_harness(&[HARNESS_FEATURE_CONVERSATION_DELETED]);
    let mut s = session();
    assert!(run_for_tool("/delete-convo .", &mut s).starts_with("queued"));
    assert!(run_for_tool("/new-convo", &mut s).starts_with("queued"));
    assert!(current.exists(), "nothing runs under the turn");
    let (ran, _) = ecap(|| run_deferred(&mut s));
    assert!(ran && !current.exists());
    assert!(conversation::paths().is_empty(), "the queued /new-convo did not run");
    assert_eq!(ending(), Some(0));
}

fn restart_events() -> Vec<String> {
    microharness_events::events::test_recorded().into_iter().filter(|l| l.contains(r#""type":"restart-requested""#)).collect()
}

#[test]
fn restart_is_safe_and_queues_under_a_tool_call() {
    assert!(is_safe("/restart") && is_safe("/restart new build"));
    let fx = Fx::new();
    let current = fx.convo(STAMP_A, &["chat"]);
    start_at(&current);
    let mut s = session();
    assert!(run_for_tool("/restart new build", &mut s).starts_with("queued"));
    assert!(!crate::restart::pending(), "nothing runs under the turn");
    let (ran, _) = ecap(|| run_deferred(&mut s));
    assert!(ran && crate::restart::pending());
    crate::restart::reset();
}

#[test]
fn restart_under_a_harness_that_offers_it_says_so_last_and_lets_go() {
    let fx = Fx::new();
    let current = fx.convo(STAMP_A, &["chat"]);
    start_at(&current);
    under_harness(&[microprotocol::ui_events::HARNESS_FEATURE_RESTART_REQUESTED]);
    microharness_events::events::test_record_on();
    assert_eq!(crate::restart::restarting(), None, "nothing asked");
    let (quit, _) = run("/restart new build", &mut session());
    assert!(!quit && crate::restart::pending() && restart_events().is_empty());
    assert_eq!(crate::restart::restarting(), Some(0));
    assert_eq!(restart_events(), [r#"{"type":"restart-requested","reason":"new build"}"#]);
    assert_eq!(crate::restart::restarting(), None, "once");
    // a second one within a minute is refused
    let (_, out) = run("/restart again", &mut session());
    assert!(out.contains("refused") && !crate::restart::pending(), "{out}");
    microharness_events::events::test_record_off();
}

#[test]
fn restart_elsewhere_re_executes_on_the_same_conversation_and_the_next_start_says_why() {
    let fx = Fx::new();
    let current = fx.convo(STAMP_A, &["chat"]);
    start_at(&current);
    crate::restart::REEXEC_SEEN.lock().unwrap().clear();
    crate::ui::viewer::heard(microprotocol::ui_events::Request::Harness { features: vec!["viewer".into(), "editor".into()],
                                                                          version: "9.9".into(), fenced_links: vec![] });
    crate::ui::viewer::editors_open(vec!["a.md".into()]);
    let (_, _) = run("/restart", &mut session());
    assert_eq!(crate::restart::restarting(), Some(1), "the test's exec does not happen");
    let seen = crate::restart::REEXEC_SEEN.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    // the new process: the agent, and the client's harness and editors lines, travel in `--restart-from`, and come
    // back as heard, once
    let carried = crate::ui::viewer::carry().expect("the harness is carried");
    assert!(seen[0][0].starts_with(&format!("{}=", crate::restart::FLAG)), "{:?}", seen[0]);
    crate::ui::viewer::reset();
    assert!(!crate::ui::viewer::harness_offers("viewer"));
    let rest = crate::restart::take_handoff(&seen[0]).unwrap();
    assert!(!rest.iter().any(|a| a.starts_with(crate::restart::FLAG)), "the flag is taken off: {rest:?}");
    assert_eq!(crate::restart::convo_override(), Some(conversation::file_name(&current)));
    assert_eq!(crate::restart::convo_override(), None, "read once");
    let (_, out) = ecap(crate::restart::restore_harness);
    assert!(!out.contains("deprecated"), "{out}");
    assert!(crate::ui::viewer::harness_offers("viewer") && crate::ui::viewer::harness_offers("editor"));
    assert_eq!(crate::ui::viewer::carry().as_deref(), Some(carried.as_str()));
    crate::ui::viewer::restore("not json");
    // the new process: the echo once, the model's note once
    let (_, out) = ecap(|| crate::restart::announce("[session: x]"));
    assert!(out.contains("restarted") && out.contains("session: x"), "{out}");
    let (_, again) = ecap(|| crate::restart::announce("[session: x]"));
    assert!(again.is_empty());
    assert!(crate::restart::take_note().unwrap().contains("restarted"));
    assert_eq!(crate::restart::take_note(), None);
}

#[test]
fn a_restart_from_a_tool_call_is_mid_turn_and_the_harness_is_told_so_and_sends_the_carry_on() {
    let fx = Fx::new();
    let current = fx.convo(STAMP_A, &["chat"]);
    start_at(&current);
    under_harness(&[microprotocol::ui_events::HARNESS_FEATURE_RESTART_REQUESTED]);
    microharness_events::events::test_record_on();
    let mut s = session();
    assert!(run_for_tool("/restart reinstalled", &mut s).starts_with("queued"));
    let (ran, _) = ecap(|| run_deferred(&mut s));
    assert!(ran && crate::restart::pending());
    assert_eq!(crate::restart::restarting(), Some(0));
    assert_eq!(restart_events(), [r#"{"type":"restart-requested","reason":"reinstalled","mid_turn":true}"#]);
    // the harness sends the carry-on itself: the new process starts no turn of its own, and the note says why
    assert_eq!(crate::restart::take_carry_on(), None);
    assert!(crate::restart::take_note().unwrap().contains("while you were working"));
    microharness_events::events::test_record_off();
}

#[test]
fn a_restart_from_a_tool_call_with_no_harness_carries_on_by_itself_once_and_counts_for_the_guard() {
    let fx = Fx::new();
    let current = fx.convo(STAMP_A, &["chat"]);
    start_at(&current);
    crate::ui::viewer::reset(); // no harness to relaunch it: MICA re-executes itself
    crate::restart::REEXEC_SEEN.lock().unwrap().clear();
    let mut s = session();
    assert!(run_for_tool("/restart", &mut s).starts_with("queued"));
    let (ran, _) = ecap(|| run_deferred(&mut s));
    assert!(ran);
    assert_eq!(crate::restart::restarting(), Some(1), "the test's exec does not happen");
    // the new process: it starts the turn itself, once, and the note says why
    assert_eq!(crate::restart::take_carry_on().as_deref(), Some(crate::restart::CARRY_ON));
    assert_eq!(crate::restart::take_carry_on(), None, "once");
    let note = crate::restart::take_note().unwrap();
    assert!(note.starts_with("[restart: ") && note.contains("while you were working"), "{note}");
    // a restart loop: the carried-on turn restarting again is refused for a minute
    let (_, out) = run("/restart again", &mut session());
    assert!(out.contains("refused") && !crate::restart::pending(), "{out}");
}

#[test]
fn a_restart_from_the_prompt_is_not_mid_turn_and_starts_no_turn() {
    let fx = Fx::new();
    let current = fx.convo(STAMP_A, &["chat"]);
    start_at(&current);
    crate::ui::viewer::reset();
    crate::restart::REEXEC_SEEN.lock().unwrap().clear();
    let (_, _) = run("/restart new build", &mut session());
    assert_eq!(crate::restart::restarting(), Some(1));
    assert_eq!(crate::restart::take_carry_on(), None, "the human restarted it from the prompt: nothing was running");
    assert_eq!(crate::restart::take_note().unwrap(), "[restart: the harness restarted on this conversation at your request or the human's: new build]");
}

#[test]
fn the_carry_on_is_owed_only_to_a_recent_mid_turn_restart_not_yet_noted_and_not_already_carried() {
    let fx = Fx::new();
    let current = fx.convo(STAMP_A, &["chat"]);
    start_at(&current);
    let marker = current.join(crate::restart::MARKER);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let write = |marker_json: serde_json::Value| std::fs::write(&marker, marker_json.to_string()).unwrap();
    let owed = serde_json::json!({"at": now, "reason": null, "announced": false, "noted": false, "mid_turn": true, "carried": false});
    // too old: the marker is 300 s or more old
    write(serde_json::json!({"at": now - 300, "reason": null, "announced": false, "noted": false, "mid_turn": true, "carried": false}));
    assert_eq!(crate::restart::take_carry_on(), None, "too old");
    // the model was told already
    write(serde_json::json!({"at": now, "reason": null, "announced": false, "noted": true, "mid_turn": true, "carried": false}));
    assert_eq!(crate::restart::take_carry_on(), None, "already noted");
    // a marker an older MICA wrote has neither field: no carry-on, and no panic
    write(serde_json::json!({"at": now, "reason": null, "announced": false, "noted": false}));
    assert_eq!(crate::restart::take_carry_on(), None, "an old marker");
    // not mid-turn
    write(serde_json::json!({"at": now, "reason": null, "announced": false, "noted": false, "mid_turn": false, "carried": true}));
    assert_eq!(crate::restart::take_carry_on(), None, "a restart from the prompt");
    // no marker at all
    std::fs::remove_file(&marker).unwrap();
    assert_eq!(crate::restart::take_carry_on(), None, "no marker");
    // owed: once
    write(owed);
    assert_eq!(crate::restart::take_carry_on().as_deref(), Some(crate::restart::CARRY_ON));
    assert_eq!(crate::restart::take_carry_on(), None, "once");
}

// --- /agent X and /agent-new under a container that takes `switch-requested` ---------------

/// the `switch-requested` events recorded so far
fn switch_events() -> Vec<String> {
    microharness_events::events::test_recorded().into_iter().filter(|l| l.contains(r#""type":"switch-requested""#)).collect()
}

/// the launch's variable set for the test, cleared again however it ends
struct ByEnv;

impl ByEnv {
    fn on() -> ByEnv {
        crate::switch::set_by_env_for_tests(true);
        ByEnv
    }
}

impl Drop for ByEnv {
    fn drop(&mut self) {
        crate::switch::set_by_env_for_tests(false);
        crate::switch::reset();
    }
}

#[test]
fn a_switch_under_the_variable_sends_switch_requested_last_lets_go_and_exits_zero() {
    let fx = Fx::new();
    let current = fx.convo(STAMP_A, &["mine"]);
    let other = fx.convo(STAMP_B, &["other"]);
    start_at(&current);
    assert!(conversation::acquire_lock(&current));
    let _env = ByEnv::on();
    // the variable alone, with no `harness` line: audit and limited resume act as with no harness
    assert!(!crate::ui::viewer::under_fxmacroscope());
    microharness_events::events::test_record_on();
    let (quit, out) = run(&format!("/agent {STAMP_B}"), &mut session());
    assert!(!quit && crate::switch::pending(), "{out}");
    assert_eq!(conversation::current_path(), current, "nothing swaps in place");
    assert!(switch_events().is_empty(), "the prompt loop sends it, last");
    assert!(lock_is_free(&other), "the new MICA takes the target's lock, not this one");
    assert_eq!(crate::switch::switching(), Some(0));
    let target = crate::switch::stamp_of(&other);
    assert!(target.contains(STAMP_B), "{target}");
    assert_eq!(switch_events(), [format!(r#"{{"type":"switch-requested","agent":"{target}"}}"#)]);
    assert!(lock_is_free(&current), "this agent is let go");
    assert_eq!(crate::switch::switching(), None, "once");
    microharness_events::events::test_record_off();
}

#[test]
fn a_switch_under_a_harness_that_offers_it_is_queued_and_a_refusal_stays_put() {
    let fx = Fx::new();
    let current = fx.convo(STAMP_A, &["mine"]);
    let other = fx.convo(STAMP_B, &["other"]);
    start_at(&current);
    under_harness(&[microprotocol::ui_events::HARNESS_FEATURE_SWITCH_REQUESTED]);
    let _env = ByEnv; // no variable: the harness line offers it; cleared after
    // a target another session holds is refused here, and nothing is queued
    let held = flock_other(&other);
    let (_, out) = run(&format!("/agent {STAMP_B}"), &mut session());
    assert!(out.contains("active in another window") && !crate::switch::pending(), "{out}");
    drop(held);
    // the current agent, and one that is not there: refused as before
    let (_, out) = run(&format!("/agent {STAMP_A}"), &mut session());
    assert!(out.contains("already in") && !crate::switch::pending(), "{out}");
    let (_, _) = run("/agent no-such-agent", &mut session());
    assert!(!crate::switch::pending());
    // free: queued
    let (_, _) = run(&format!("/agent {STAMP_B}"), &mut session());
    assert!(crate::switch::pending());
    assert_eq!(conversation::current_path(), current);
}

#[test]
fn agent_new_under_the_variable_makes_the_package_and_switches_to_it() {
    let fx = Fx::new();
    let current = fx.convo(STAMP_A, &["mine"]);
    start_at(&current);
    let _env = ByEnv::on();
    microharness_events::events::test_record_on();
    let (_, out) = run("/agent-new", &mut session());
    assert!(crate::switch::pending(), "{out}");
    let made: Vec<_> = conversation::paths().into_iter().filter(|p| *p != current).collect();
    assert_eq!(made.len(), 1, "{made:?}");
    assert!(microharness_convos::names::package_of(&made[0]).is_some(), "a new agent is a package");
    assert_eq!(crate::switch::switching(), Some(0));
    assert_eq!(switch_events(), [format!(r#"{{"type":"switch-requested","agent":"{}"}}"#, crate::switch::stamp_of(&made[0]))]);
    assert!(lock_is_free(&made[0]), "the new MICA takes it");
    microharness_events::events::test_record_off();
}

#[test]
fn a_switch_from_a_tool_call_waits_for_the_turn_and_runs_nothing_after_it() {
    let fx = Fx::new();
    let current = fx.convo(STAMP_A, &["mine"]);
    fx.convo(STAMP_B, &["other"]);
    start_at(&current);
    let _env = ByEnv::on();
    let mut s = session();
    assert!(run_for_tool(&format!("/agent {STAMP_B}"), &mut s).starts_with("queued"));
    assert!(run_for_tool("/agent-new", &mut s).starts_with("queued"));
    assert!(!crate::switch::pending(), "nothing runs under the turn");
    let (ran, _) = ecap(|| run_deferred(&mut s));
    assert!(ran && crate::switch::pending());
    assert_eq!(conversation::paths().len(), 2, "the queued /agent-new did not run");
}
