//! The conversation on disk: names, the resume pick by last-active, the lock, launch and target lookup. The record
//! itself is `record`'s.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::*;
use crate::ui::slash_commands::tests::{flock_other, lock_is_free, Fx, STAMP_A, STAMP_B};
use crate::conversation;
use microprotocol::segment;

/// a directory with no segments/ (a conversation.json, say): unreadable
fn old_format(dir: &Path) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("conversation.json"), "[]").unwrap();
    dir.to_path_buf()
}

/// set a conversation's last-active in its meta.json
fn active_at(path: &Path, at: &str) {
    meta::Meta::update(path, |m| m.last_active = Some(at.into())).unwrap();
}

fn picked(fx: &Fx) -> (Option<String>, String) {
    let _ = fx;
    let (pick, out) = events::intercept(pick_free);
    (pick.map(|p| file_name(&p)), out)
}

// --- names ---------------------------------------------------------------------------------

#[test]
fn test_new_conversation_path_format() {
    let fx = Fx::new();
    let path = new_path();
    assert_eq!(path.parent(), Some(fx.convos().as_path()));
    let name = file_name(&path);
    assert!(regex::Regex::new(r"^\d{4}-\d\d-\d\d-\d{6}[+-]\d{4}$").unwrap().is_match(&name), "{name}");
    assert_eq!(name, microprotocol_util::clock::LocalTime::at(std::time::SystemTime::UNIX_EPOCH
        + std::time::Duration::from_secs(conversation::names::stamp_epoch(&path) as u64)).stamp());
}

#[test]
fn an_old_yaml_session_log_takes_no_stamp() {
    // the session log is lines of the plain logs now: a `<project>-<stamp>.yaml` left from before is no reason to
    // step past its stamp (a stamp on disk still is: the store's `a_new_path_steps_past_a_taken_stamp`)
    let _fx = Fx::new();
    let first = new_path();
    let start = std::time::SystemTime::now();
    std::fs::create_dir_all(config::state_dir()).unwrap();
    for secs in 0..6 {
        let stamp = LocalTime::at(start + std::time::Duration::from_secs(secs)).stamp();
        std::fs::write(config::state_dir().join(format!("ms-{stamp}.yaml")), "---\n").unwrap();
    }
    let second = new_path();
    let gap = conversation::names::stamp_epoch(&second) - conversation::names::stamp_epoch(&first);
    assert!(gap < 3, "stepped {gap}s past the old logs: {first:?} then {second:?}");
}

#[test]
fn test_new_conversation_path_uses_local_offset() {
    let _fx = Fx::new();
    let name = file_name(&new_path());
    let now = microprotocol_util::clock::LocalTime::now().stamp();
    assert_eq!(name[name.len() - 5..], now[now.len() - 5..]); // the local UTC offset
    assert!(regex::Regex::new(r"^20\d\d-\d\d-\d\d-\d{6}[+-]\d{4}$").unwrap().is_match(&name), "{name}");
}

#[test]
fn test_new_conversation_path_steps_past_a_taken_stamp() {
    // PORTING.md difference 7: a stamp already on disk steps forward a second
    let fx = Fx::new();
    let first = new_path();
    std::fs::create_dir_all(&first).unwrap();
    let second = new_path();
    assert_ne!(first, second);
    assert_eq!(second.parent(), Some(fx.convos().as_path()));
    assert!(conversation::names::stamp_epoch(&second) > conversation::names::stamp_epoch(&first));
}

/// the launch's `--name` names the agent it makes from the start: `<slug>.agent`, never `new-agent.agent` renamed
/// after (013530); the name is that agent's alone
#[test]
fn a_new_agent_started_with_a_name_is_made_under_it() {
    let _fx = Fx::new();
    set_new_name(Some("Rev One".to_string()));
    let path = start_new().unwrap();
    let package = path.parent().unwrap().file_name().unwrap().to_string_lossy().into_owned();
    assert!(package.starts_with("rev-one."), "{package}");
    assert_eq!(microharness_convos::meta::Meta::read(&path).name.as_deref(), Some("Rev One"));
    let next = start_new().unwrap();
    assert!(next.parent().unwrap().file_name().unwrap().to_string_lossy().starts_with("new-agent."), "{next:?}");
}

/// a start with no `--name` is `new-agent.agent`, the next `new-agent-2.agent`: no digits from the stamp (142507)
#[test]
fn a_nameless_agent_is_new_agent_and_the_next_new_agent_2() {
    let _fx = Fx::new();
    let folder = |path: &Path| path.parent().unwrap().file_name().unwrap().to_string_lossy().into_owned();
    let suffix = microprotocol_util::locations::package_suffix();
    let first = start_new().unwrap();
    assert_eq!(folder(&first), format!("new-agent{suffix}"));
    let second = start_new().unwrap();
    assert_eq!(folder(&second), format!("new-agent-2{suffix}"));
    // it answers to its folder's name, not to a number
    assert_eq!(display_name(&first), "new-agent");
    assert_eq!(display_name(&second), "new-agent-2");
}

/// a package that can't be made fails the start, naming the folder; no agent of the old store is made instead (142507)
#[test]
fn a_package_that_cannot_be_made_fails_the_start_and_writes_no_old_style_agent() {
    let fx = Fx::new();
    let root = fx.convos().parent().and_then(Path::parent).unwrap().to_path_buf();
    std::fs::write(root.join("blocker"), "a file, not a folder").unwrap();
    set_new_folder(root.join("blocker").join("inside"));
    let made = start_new();
    reset_new_folder();
    let why = made.expect_err("a start that can't make its package fails").to_string();
    assert!(why.contains("blocker"), "the error names the folder: {why}");
    let old_style = std::fs::read_dir(fx.convos()).map(|d| d.count()).unwrap_or(0);
    assert_eq!(old_style, 0, "no agent of the old store, no .microspace/agents/ folder written");
    // a launch is a failed start too: the error is said and the process exits
    set_new_folder(root.join("blocker").join("inside"));
    STDERR_SAID.with(|s| s.borrow_mut().clear());
    let (launched, out) = events::intercept(|| launch(Some("-")));
    reset_new_folder();
    assert!(launched.is_err(), "a launch that can't make its package fails");
    let said = STDERR_SAID.with(|s| s.borrow().clone());
    assert!(said.contains("could not make the agent's package") && said.contains("blocker"), "{said}");
    assert!(!out.contains("could not make the agent's package"), "said once, on stderr: {out}");
}

#[test]
fn test_conversation_time_extracts_stamp_time() {
    assert_eq!(conversation::names::conversation_time(Path::new("convos/2026-01-03-140509+0100.json")), "140509");
}

#[test]
fn test_conversation_time_handles_odd_names() {
    assert_eq!(conversation::names::conversation_time(Path::new("convos/short.json")), "");
    assert_eq!(conversation::names::conversation_time(Path::new("convos/2026-01-03.json")), "");
}

#[test]
fn test_conversation_id_prefers_the_slug_tail() {
    assert_eq!(conversation::names::conversation_id(Path::new("convos/2026-01-03-140509+0100-locking")), "locking");
}

#[test]
fn test_conversation_id_slugifies_the_tail() {
    assert_eq!(conversation::names::conversation_id(Path::new("convos/2026-01-03-140509+0100-Quick Brown Fox")), "quick-brown-fox");
    // a tail that slugifies to nothing falls back to the time
    assert_eq!(conversation::names::conversation_id(Path::new("convos/2026-01-03-140509+0100-!!!")), "140509");
}

#[test]
fn test_conversation_id_falls_back_to_the_stamp_time() {
    assert_eq!(conversation::names::conversation_id(Path::new("convos/2026-01-03-140509+0100")), "140509");
}

#[test]
fn test_conversation_id_of_odd_names() {
    assert_eq!(conversation::names::conversation_id(Path::new("convos/short.json")), "");
    assert_eq!(conversation::names::conversation_id(Path::new("convos/2026-01-03.json")), "");
}

#[test]
fn test_stamp_datetime_parses_offset() {
    // 2026-01-03 14:05:09 +01:00 is 13:05:09 UTC
    let utc = microprotocol_util::clock::days_from_civil(2026, 1, 3) * 86_400 + 13 * 3600 + 5 * 60 + 9;
    assert_eq!(conversation::names::stamp_epoch(Path::new(STAMP_A)), utc);
    assert_eq!(conversation::names::stamp_epoch(Path::new("not-a-stamp")), i64::MIN);
}

#[test]
fn test_slug() {
    assert_eq!(conversation::names::slug("Quick Brown Fox"), "quick-brown-fox");
    assert_eq!(conversation::names::slug("  Hello, World!  "), "hello-world");
    assert_eq!(conversation::names::slug("multiple   ---dashes%%mix"), "multiple-dashes-mix");
    assert_eq!(conversation::names::slug("!!!"), "");
}

// --- the resume pick ---------------------------------------------------------------------

#[test]
fn test_pick_resumes_the_most_recently_active() {
    let fx = Fx::new();
    let a = fx.sys_only(STAMP_A);
    let b = fx.sys_only(STAMP_B); // the newer stamp
    active_at(&a, "2026-01-02T00:00:00+00:00");
    active_at(&b, "2026-01-01T00:00:00+00:00");
    assert_eq!(picked(&fx).0.as_deref(), Some(STAMP_A)); // last worked on, not the newest
    assert_eq!(held_lock_path(), Some(a)); // and locked
}

#[test]
fn test_pick_compares_last_active_as_instants_not_strings() {
    let fx = Fx::new();
    let a = fx.sys_only(STAMP_A);
    let b = fx.sys_only(STAMP_B);
    active_at(&a, "2026-01-02T10:00:00+10:00"); // 00:00 UTC, string-sorts later
    active_at(&b, "2026-01-02T01:00:00Z"); // 01:00 UTC
    assert_eq!(picked(&fx).0.as_deref(), Some(STAMP_B));
}

#[test]
fn test_pick_breaks_a_tie_by_the_stamps_instant() {
    let fx = Fx::new();
    let late = fx.sys_only("2026-01-03-180000+1000"); // 08:00 UTC, string-sorts later
    let early = fx.sys_only("2026-01-03-100000+0100"); // 09:00 UTC
    for path in [&late, &early] {
        active_at(path, "2026-01-04T00:00:00Z");
    }
    assert_eq!(picked(&fx).0.as_deref(), Some("2026-01-03-100000+0100"));
}

#[test]
fn test_pick_with_none_picks_nothing() {
    let fx = Fx::new();
    assert_eq!(picked(&fx).0, None);
    assert!(fx.convos().is_dir());
}

#[test]
fn test_pick_passes_over_a_held_conversation_naming_its_holder() {
    let fx = Fx::new();
    let a = fx.sys_only(STAMP_A);
    let b = fx.sys_only(STAMP_B);
    active_at(&a, "2026-01-02T00:00:00Z");
    active_at(&b, "2026-01-01T00:00:00Z");
    let pid = std::process::id(); // a live holder (this test binary stands in for a MICA)
    std::fs::write(a.join(LOCK_FILE), format!("{{\"format\": \"mica-conversation-lock\", \"version\": 1, \"pid\": {pid}, \"started\": \"2026-01-02 09:00\"}}")).unwrap();
    let held = flock_other(&a);
    let (pick, out) = picked(&fx);
    drop(held);
    assert_eq!(pick.as_deref(), Some(STAMP_B));
    assert!(out.contains(&format!("[140509 is active in another window: pid {pid}, started 2026-01-02 09:00 --- passed over]")), "{out}");
    assert!(!out.contains(STAMP_A), "{out}"); // the user sees the display name, never the stamp
}

#[test]
fn test_pick_with_every_one_held_picks_nothing_and_launch_starts_new() {
    let fx = Fx::new();
    let a = fx.sys_only(STAMP_A);
    let held = flock_other(&a);
    let (result, out) = events::intercept(|| launch(None));
    drop(held);
    let fresh = result.unwrap();
    assert_ne!(fresh, a);
    assert!(out.contains("[140509 is active in another window") && out.contains("passed over]"), "{out}");
    assert_eq!(held_lock_path(), Some(fresh));
}

#[test]
fn test_last_active_without_meta_falls_back_to_the_stamp() {
    let fx = Fx::new();
    let b = fx.convos().join(STAMP_B);
    std::fs::create_dir_all(&b).unwrap();
    assert_eq!(last_active(&b), conversation::names::stamp_epoch(&b)); // no record at all
    active_at(&b, "not a time");
    assert_eq!(last_active(&b), conversation::names::stamp_epoch(&b)); // an unreadable one falls back too
}

#[test]
fn test_iso_epoch_reads_rfc_3339() {
    let base = microprotocol_util::clock::days_from_civil(2026, 11, 6) * 86_400 + 2 * 3600 + 60 + 58;
    assert_eq!(iso_epoch("2026-11-06T13:01:58+11:00"), Some(base));
    assert_eq!(iso_epoch("2026-11-06T02:01:58Z"), Some(base));
    assert_eq!(iso_epoch("2026-11-06T02:01:58.123Z"), Some(base));
    assert_eq!(iso_epoch("2026-11-05T21:01:58.5-05:00"), Some(base));
    for bad in ["", "2026-11-06", "2026-11-06 02:01:58Z", "2026-11-06T02:01:58", "2026-11-06T02:01:58+1100", "2026-13-06T02:01:58Z"] {
        assert_eq!(iso_epoch(bad), None, "{bad}");
    }
}

#[test]
fn test_touch_writes_last_active_now_with_the_local_offset() {
    let fx = Fx::new();
    let a = fx.sys_only(STAMP_A);
    let before = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    touch(&a);
    let at = meta::Meta::read(&a).last_active.unwrap();
    assert!(regex::Regex::new(r"^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d[+-]\d\d:\d\d$").unwrap().is_match(&at), "{at}");
    assert_eq!(at, microprotocol_util::clock::LocalTime::at(std::time::UNIX_EPOCH + std::time::Duration::from_secs(iso_epoch(&at).unwrap() as u64)).iso_seconds());
    assert!((iso_epoch(&at).unwrap() - before).abs() <= 2);
}

#[test]
fn test_touch_human_writes_last_human_and_touch_alone_does_not() {
    let fx = Fx::new();
    let a = fx.sys_only(STAMP_A);
    touch(&a);
    assert_eq!(meta::Meta::read(&a).last_human, None, "a turn from mail or an agent only touches last-active");
    let before = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    touch_human(&a);
    let meta = meta::Meta::read(&a);
    let at = meta.last_human.unwrap();
    assert!(regex::Regex::new(r"^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d[+-]\d\d:\d\d$").unwrap().is_match(&at), "{at}");
    assert!((iso_epoch(&at).unwrap() - before).abs() <= 2);
    assert!(meta.last_active.is_some(), "last-active is kept");
}

#[test]
fn test_z_archive_is_never_a_conversation() {
    let fx = Fx::new();
    let archived = fx.convos().join("z_archive").join(STAMP_B);
    microprotocol_testkit::write_conversation(&archived, &[]);
    active_at(&archived, "2099-01-01T00:00:00Z");
    let a = fx.sys_only(STAMP_A);
    assert_eq!(paths(), vec![a.clone()]);
    assert_eq!(picked(&fx).0.as_deref(), Some(STAMP_A));
    let (found, out) = events::intercept(|| find(""));
    assert_eq!(found, None);
    assert!(!out.contains("z_archive") && !out.contains(STAMP_B), "{out}");
    let (found, _) = events::intercept(|| find("z_archive"));
    assert_eq!(found, None);
    let (found, _) = events::intercept(|| find(STAMP_B));
    assert_eq!(found, None);
}

// --- the conversation lock -----------------------------------------------------------------

#[test]
fn test_lock_acquires_and_releases() {
    let fx = Fx::new();
    let conv = fx.env.root.join("conv");
    std::fs::create_dir_all(&conv).unwrap();
    assert!(acquire_lock(&conv));
    assert_eq!(held_lock_path(), Some(conv.clone()));
    let payload: Value = serde_json::from_str(&std::fs::read_to_string(conv.join(LOCK_FILE)).unwrap()).unwrap();
    assert_eq!(payload["format"], "mica-conversation-lock");
    assert_eq!(payload["version"], 1);
    assert_eq!(payload["pid"], std::process::id());
    assert_eq!(payload["started"], session_started());
    assert!(acquire_lock(&conv)); // already ours: no self-conflict
    release_lock();
    assert_eq!(held_lock_path(), None);
    assert!(lock_is_free(&conv));
    assert_eq!(std::fs::read_to_string(conv.join(LOCK_FILE)).unwrap(), "");
}

#[test]
fn test_a_swap_empties_the_payload_left_behind() {
    let fx = Fx::new();
    let (a, b) = (fx.env.root.join("a"), fx.env.root.join("b"));
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    assert!(acquire_lock(&a));
    assert!(acquire_lock(&b));
    assert_eq!(std::fs::read_to_string(a.join(LOCK_FILE)).unwrap(), "");
    let payload: Value = serde_json::from_str(&std::fs::read_to_string(b.join(LOCK_FILE)).unwrap()).unwrap();
    assert_eq!(payload["pid"], std::process::id());
    release_lock();
}

#[test]
fn test_lock_refuses_a_conversation_another_session_holds() {
    let fx = Fx::new();
    let conv = fx.env.root.join("conv");
    std::fs::create_dir(&conv).unwrap();
    let _other = flock_other(&conv);
    assert!(!acquire_lock(&conv));
}

#[test]
fn test_lock_payload_reads_the_holder_identity_the_acquirer_wrote() {
    let fx = Fx::new();
    let conv = fx.env.root.join("conv");
    std::fs::create_dir(&conv).unwrap();
    assert!(acquire_lock(&conv));
    assert_eq!(lock_payload(&conv, false), format!("pid {}, started {}", std::process::id(), session_started()));
}

#[test]
fn test_lock_payload_degrades_without_losing_information() {
    let fx = Fx::new();
    let conv = fx.env.root.join("conv");
    std::fs::create_dir(&conv).unwrap();
    assert_eq!(lock_payload(&conv, false), "holder unknown"); // no file at all
    std::fs::write(conv.join(LOCK_FILE), "").unwrap();
    assert_eq!(lock_payload(&conv, false), "holder unknown"); // empty
    std::fs::write(conv.join(LOCK_FILE), "not json").unwrap();
    assert_eq!(lock_payload(&conv, false), "holder unknown"); // not JSON
    std::fs::write(conv.join(LOCK_FILE), "{\"pid\": 7}").unwrap();
    assert_eq!(lock_payload(&conv, false), "holder unknown"); // JSON, but no format
}

#[test]
fn test_lock_second_process_waits_free_after_crash() {
    let fx = Fx::new();
    let conv = fx.env.root.join("conv");
    std::fs::create_dir(&conv).unwrap();
    let other = flock_other(&conv);
    assert!(!acquire_lock(&conv));
    drop(other); // the crash: the kernel drops the flock with the fd
    assert!(acquire_lock(&conv));
}

#[test]
fn test_lock_survives_a_rename_of_the_directory() {
    let fx = Fx::new();
    let conv = fx.env.root.join("conv");
    std::fs::create_dir_all(&conv).unwrap();
    assert!(acquire_lock(&conv));
    let renamed = fx.env.root.join("conv-renamed");
    std::fs::rename(&conv, &renamed).unwrap();
    assert!(!lock_is_free(&renamed)); // the flock rode along with the open file description
}

#[test]
fn test_lock_unwritable_dir_warns_but_runs() {
    let fx = Fx::new();
    let blocker = fx.env.root.join("blocker");
    std::fs::write(&blocker, "").unwrap(); // mkdir under a file fails
    let (ok, out) = microharness_events::events::intercept(|| acquire_lock(&blocker.join("conv")));
    assert!(ok); // best-effort, never refused
    assert!(out.contains("no conversation lock"), "{out}");
}

#[test]
fn test_lock_survives_an_unwritable_agents_dir() {
    let fx = Fx::new();
    let blocker = fx.env.root.join("blocker");
    std::fs::write(&blocker, "").unwrap();
    let (ok, out) = microharness_events::events::intercept(|| acquire_lock(&blocker.join("c")));
    assert!(ok);
    assert!(out.contains("no conversation lock"), "{out}");
}

#[test]
fn test_locked_conversations_reports_only_held_ones() {
    let fx = Fx::new();
    let a = fx.sys_only(STAMP_A);
    let b = fx.sys_only(STAMP_B);
    let held = flock_other(&a);
    let locked = locked_names();
    drop(held);
    assert_eq!(locked.into_iter().collect::<Vec<_>>(), vec![STAMP_A.to_string()]);
    assert!(!b.join(LOCK_FILE).exists()); // the listing must not litter B with a mica.lock file
}

#[test]
fn test_locked_conversations_excludes_our_own_held_conversation() {
    let fx = Fx::new();
    let a = fx.sys_only(STAMP_A);
    assert!(acquire_lock(&a)); // this session holds STAMP_A
    assert!(locked_names().is_empty()); // free to rename or delete it
}

// --- launch --------------------------------------------------------------------------------

#[test]
fn test_launch_refuses_a_named_held_convo_lists_choices_and_exits() {
    let fx = Fx::new();
    let a = fx.sys_only(STAMP_A);
    fx.sys_only(STAMP_B);
    let held = flock_other(&a);
    STDERR_SAID.with(|s| s.borrow_mut().clear());
    let (result, out) = microharness_events::events::intercept(|| launch(Some(STAMP_A)));
    drop(held);
    assert_eq!(result.err(), Some(Fatal::Code(2)));
    // the refusal is said on stderr (once), not as a notice: the hub keeps the last of a start's stderr
    let said = STDERR_SAID.with(|s| s.borrow().clone());
    assert!(said.contains("140509 is active in another window"), "{said}");
    assert!(!out.contains("active in another window"), "{out}");
    assert!(out.contains("  140509  [in use]") && out.contains("  090000"), "{out}");
    // display names, never stamps: only the lock file's path, for `lsof`, holds one (no live MICA is named)
    let out = out.replace(&a.join(LOCK_FILE).display().to_string(), "<lock>");
    assert!(!out.contains(STAMP_A) && !out.contains(STAMP_B), "{out}");
    assert!(out.contains("microscope <a name from the list above>")); // and the exact command line to resolve one
}

#[test]
fn test_launch_with_an_ambiguous_name_says_so_on_stderr() {
    let fx = Fx::new();
    fx.sys_only(STAMP_A);
    fx.sys_only(STAMP_B);
    STDERR_SAID.with(|s| s.borrow_mut().clear());
    let (result, out) = microharness_events::events::intercept(|| launch(Some("2026-01")));
    assert_eq!(result.err(), Some(Fatal::Code(2)));
    let said = STDERR_SAID.with(|s| s.borrow().clone());
    assert!(said.contains("matches 2 agents"), "{said}");
    assert!(!out.contains("matches 2 agents"), "{out}");
}

#[test]
fn test_launch_convo_flag_dash_starts_fresh() {
    let fx = Fx::new();
    fx.sys_only(STAMP_A); // a newest exists to be ignored
    let fresh = launch(Some("-")).unwrap();
    assert_ne!(file_name(&fresh), STAMP_A);
    assert_eq!(current_path(), fresh);
    assert!(segment::segments_dir(&fresh).is_dir());
    assert_eq!(held_lock_path(), Some(fresh.clone()));
    assert_eq!(fx.pointer(), file_name(&fresh));
}

/// the `id` of the `conversation-changed` that `sync_id` sends
fn synced_id() -> String {
    events::test_record_on();
    sync_id();
    let lines = events::test_recorded();
    events::test_record_off();
    lines.iter().filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .find(|v| v["type"] == "conversation-changed")
        .and_then(|v| v["id"].as_str().map(str::to_string))
        .expect("a conversation-changed")
}

#[test]
fn conversation_changed_keeps_the_short_id_not_the_display_name() {
    let fx = Fx::new();
    // a nameless package: its folder's name on the wire, `new-agent`, as the user sees it
    let fresh = launch(None).unwrap();
    let id = synced_id();
    assert_eq!(id, conversation::names::conversation_id(&fresh));
    assert_eq!(id, "new-agent");
    // a file agent: the same short id, though the user sees its file's path
    let root = fx.convos().parent().and_then(Path::parent).unwrap().to_path_buf();
    std::fs::write(root.join("notes.md"), "x").unwrap();
    let package = root.join(format!("notes.md{}", microprotocol_util::locations::package_suffix()));
    std::fs::create_dir_all(package.join("conversation")).unwrap();
    std::fs::write(package.join("agent.json"),
                   r#"{"format":"fx-agent","version":1,"stamp":"2026-01-03-130000+0000","kind":"editor","about":"notes.md"}"#).unwrap();
    store().rescan();
    set_current_path(package.join("conversation"));
    assert_eq!(synced_id(), conversation::names::conversation_id(&package.join("conversation")));
}

#[test]
fn test_launch_with_no_conversations_starts_a_new_one() {
    let fx = Fx::new();
    let fresh = launch(None).unwrap();
    // a new agent is a package: `<root>/agents/new-agent.agent/conversation`, with its `agent.json`
    let package = microharness_convos::names::package_of(&fresh).expect("a package").to_path_buf();
    assert_eq!(package.parent(), fx.convos().parent().and_then(Path::parent).map(|root| root.join("agents")).as_deref());
    assert!(package.join("agent.json").is_file());
    assert!(segment::segments_dir(&fresh).is_dir()); // created up front, renameable before any message
    assert!(record::is_fresh(&fresh));
}

#[test]
fn test_launch_refuses_a_conversation_without_segments_and_starts_a_new_one() {
    let fx = Fx::new();
    let old = old_format(&fx.convos().join(STAMP_A));
    let (result, out) = events::intercept(|| launch(Some(STAMP_A)));
    let fresh = result.unwrap();
    assert_ne!(fresh, old);
    assert!(out.contains(&format!("[cannot open conversation {STAMP_A}: cannot read")), "{out}");
    assert!(old.join("conversation.json").is_file() && !segment::segments_dir(&old).exists()); // left as it was
    assert!(lock_is_free(&old));
    assert_eq!(held_lock_path(), Some(fresh.clone()));
    assert_eq!(record::conversation(), Some(fresh));
}

#[test]
fn test_launch_reports_a_torn_last_line_and_resumes() {
    let fx = Fx::new();
    let a = fx.convo(STAMP_A, &["before the crash"]);
    let name = segment::names(&a).unwrap().pop().unwrap();
    let file = segment::segments_dir(&a).join(name);
    let mut text = std::fs::read_to_string(&file).unwrap();
    text.push_str("{\"kind\": \"user\", \"te");
    std::fs::write(&file, text).unwrap();
    let (result, out) = events::intercept(|| launch(Some(STAMP_A)));
    assert_eq!(result.unwrap(), a);
    assert!(out.contains("[dropped an incomplete last entry from"), "{out}");
    assert!(std::fs::read_to_string(&file).unwrap().ends_with("}\n")); // repaired: the next append starts clean
    assert_eq!(record::conversation(), Some(a));
}

#[test]
fn test_launch_convo_flag_by_name() {
    let fx = Fx::new();
    fx.sys_only(STAMP_A);
    fx.sys_only(STAMP_B);
    assert_eq!(file_name(&launch(Some(STAMP_A)).unwrap()), STAMP_A);
}

#[test]
fn test_launch_convo_flag_unknown_target_exits() {
    let fx = Fx::new();
    fx.sys_only(STAMP_A);
    let (result, _) = events::intercept(|| launch(Some("2099-01-01-000000+0000")));
    assert_eq!(result.err(), Some(Fatal::Code(2)));
}

#[test]
fn test_launch_without_a_target_resumes_locks_and_marks_it_active() {
    let fx = Fx::new();
    let b = fx.sys_only(STAMP_B);
    assert_eq!(launch(None).unwrap(), b);
    assert_eq!(held_lock_path(), Some(b));
    assert_eq!(fx.pointer(), STAMP_B);
}

// --- the conversation's id for the tools ---------------------------------------------------

#[test]
fn test_point_at_marks_the_conversation_active_and_names_it_for_the_tools() {
    let fx = Fx::new();
    point_at(&fx.sys_only(&format!("{STAMP_A}-quick-brown-fox")));
    assert_eq!(fx.pointer(), format!("{STAMP_A}-quick-brown-fox"));
    assert_eq!(env_id(), format!("{STAMP_A}-quick-brown-fox")); // the directory name, not the short id
}

#[test]
fn a_conversation_has_a_tmp_folder_named_by_its_stamp_that_goes_when_it_is_archived() {
    let fx = Fx::new();
    let path = fx.sys_only(&format!("{STAMP_A}-quick-brown-fox"));
    set_current_path(path.clone());
    let tmp = std::path::PathBuf::from(microprotocol_util::locations::microspace_root()).join("tmp").join(STAMP_A);
    assert_eq!(tmp_dir(), Some(tmp.clone()));
    assert!(tmp.is_dir());
    let vars = env_vars();
    let (id, tmp_s) = (format!("{STAMP_A}-quick-brown-fox"), tmp.to_string_lossy().into_owned());
    // a tool sees both names of each pair
    // and its home, an absolute path (the root here); an agent of the old store has no package to name
    // and the microspace's own tmp/, which `$(microspace-tmp)/` names
    let home = microprotocol_util::locations::microspace_root();
    let shared = std::path::Path::new(&home).join("tmp").to_string_lossy().into_owned();
    // and the microspace's two paths, given explicitly: this process no longer sets them (052737)
    let dotdir = microprotocol_util::locations::microspace_dotdir().to_string_lossy().into_owned();
    assert_eq!(vars, vec![(AGENT_ENV, id.clone()), (CONVERSATION_ENV, id),
                          (AGENT_TMP_ENV, tmp_s.clone()), (CONVERSATION_TMP_ENV, tmp_s),
                          ("MICA_MICROSPACE_ROOT", home.clone()), ("MICA_MICROSPACE_DOTDIR", dotdir), ("MICA_HOME", home),
                          (microprotocol_util::locations::MICROSPACE_TMP_ENV_VAR, shared)]);
    // opening a conversation makes its folder too
    std::fs::remove_dir_all(&tmp).unwrap();
    touch(&path);
    assert!(tmp.is_dir());
    store().archive(&path).unwrap();
    assert!(!tmp.exists());
}

// --- target lookup -------------------------------------------------------------------------

#[test]
fn test_find_conversation_dot_is_current() {
    let fx = Fx::new();
    let current = fx.sys_only(STAMP_B);
    set_current_path(current.clone());
    assert_eq!(find("."), Some(current));
}

#[test]
fn test_find_conversation_current_is_the_current_one_in_any_case() {
    let fx = Fx::new();
    let current = fx.sys_only(STAMP_B);
    let other = fx.sys_only(&format!("{STAMP_A}-quick-brown-fox"));
    set_current_path(current.clone());
    for word in ["current", "Current", "CURRENT"] {
        assert_eq!(find(word), Some(current.clone()), "{word}");
    }
    assert_eq!(find("quick-brown-fox"), Some(other), "a name is still a name");
}

#[test]
fn test_find_conversation_by_full_name_with_or_without_slug() {
    let fx = Fx::new();
    let named = fx.sys_only(&format!("{STAMP_A}-quick-brown-fox"));
    let bare = fx.sys_only(STAMP_B);
    assert_eq!(find(&format!("{STAMP_A}-quick-brown-fox")), Some(named));
    assert_eq!(find(STAMP_B), Some(bare));
}

#[test]
fn test_find_conversation_by_slug_typed_in_any_case() {
    let fx = Fx::new();
    let named = fx.sys_only(&format!("{STAMP_A}-quick-brown-fox"));
    assert_eq!(find("Quick-Brown Fox"), Some(named));
}

#[test]
fn test_find_conversation_slug_matches_whole_not_a_tail() {
    let fx = Fx::new();
    let docs = fx.sys_only(&format!("{STAMP_A}-docs"));
    fx.sys_only(&format!("{STAMP_B}-dev-docs"));
    assert_eq!(find("docs"), Some(docs));
    assert_eq!(microharness_events::events::intercept(|| find("fox")).0, None);
}

#[test]
fn test_find_conversation_by_stamp_prefix() {
    let fx = Fx::new();
    let named = fx.sys_only(&format!("{STAMP_A}-quick-brown-fox"));
    fx.sys_only(STAMP_B);
    assert_eq!(find("2026-01-03"), Some(named.clone()));
    assert_eq!(find("2026-01-03-140509"), Some(named.clone()));
    let named_again = named;
    // a stamp prefix, not a slug: the stamp with a slug is the stale full name of the agent of that stamp
    assert_eq!(microharness_events::events::intercept(|| find("2026-01-03-140509+0100-quick")).0, Some(named_again));
    assert_eq!(microharness_events::events::intercept(|| find("2026-02-03-140509+0100-quick")).0, None);
}

#[test]
fn test_find_conversation_stamp_prefix_ambiguity_lists_the_matches() {
    let fx = Fx::new();
    fx.sys_only(STAMP_A);
    fx.sys_only(STAMP_B);
    let (found, out) = microharness_events::events::intercept(|| find("2026-01"));
    assert_eq!(found, None);
    assert!(out.contains("matches 2 agents") && out.contains("090000") && out.contains("140509") && !out.contains(STAMP_A), "{out}");
}

#[test]
fn test_find_conversation_with_no_argument_lists_or_says_none() {
    let _fx = Fx::new();
    let (found, out) = microharness_events::events::intercept(|| find(""));
    assert_eq!(found, None);
    assert!(out.contains("no agents"), "{out}");
}

#[test]
fn test_attachments_dir_sits_beside_the_conversation() {
    let fx = Fx::new();
    set_current_path(fx.convos().join(STAMP_A));
    assert_eq!(attachments_dir(), fx.convos().join(STAMP_A).join("attachments"));
}

/// a rename while the core runs moves the agent's folder: what the core
/// writes next must fail, never make the old name again
#[test]
fn a_rename_while_the_core_runs_creates_nothing() {
    let fx = Fx::new();
    let old = fx.convos().join(STAMP_A);
    set_current_path(old.clone());
    assert!(!old.exists());
    assert!(make_dirs_in_agent(&old.join("attachments")).is_err());
    assert!(microharness_convos::meta::Meta::default().write(&old).is_err());
    assert!(microharness_convos::lock::Lock::acquire(&old).is_err());
    assert!(!old.exists(), "nothing made the old folder again");
    // with the agent's folder there, the same call works
    std::fs::create_dir_all(&old).unwrap();
    assert!(make_dirs_in_agent(&old.join("attachments")).is_ok());
}

/// every path under `dir` with its bytes, for "the tree is byte-identical afterwards"
fn snapshot(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            out.push((path.clone(), Vec::new()));
            out.extend(snapshot(&path));
        } else {
            out.push((path.clone(), std::fs::read(&path).unwrap()));
        }
    }
    out.sort();
    out
}

#[test]
fn an_old_convos_store_without_agents_is_refused_naming_the_script_and_moving_nothing() {
    let space = tempfile::tempdir().unwrap();
    let dotdir = space.path().join(".microspace");
    let old = dotdir.join("convos").join("2026-01-03-140509+1100-quick-brown-fox");
    std::fs::create_dir_all(old.join("segments")).unwrap();
    std::fs::write(old.join("meta.json"), "{}").unwrap();
    let before = snapshot(&dotdir);

    let message = unupgraded_store(&dotdir).expect("refused");
    assert!(message.contains("agents-dir.py --root ~/Development/fx-agents --all-quiet"), "{message}");
    assert!(message.contains(&format!("agents-dir.py --microspace {}", space.path().display())), "{message}");
    assert!(message.contains(&dotdir.display().to_string()) && message.contains("convos/") && message.contains("agents/"), "{message}");
    assert_eq!(snapshot(&dotdir), before, "nothing was moved, made or removed");
    assert!(!dotdir.join("agents").exists());

    // with agents/ present it starts, even beside a convos/
    std::fs::create_dir(dotdir.join("agents")).unwrap();
    assert_eq!(unupgraded_store(&dotdir), None);
    // and a fresh microspace (neither) starts
    let fresh = tempfile::tempdir().unwrap();
    assert_eq!(unupgraded_store(&fresh.path().join(".microspace")), None);
}


// --- packages: following a moved folder, and a moved microspace ----------------------------

#[test]
fn a_package_agent_names_its_package_for_the_tools() {
    let _fx = Fx::new();
    let fresh = launch(None).unwrap();
    let package = microharness_convos::names::package_of(&fresh).unwrap().to_path_buf();
    // a debug build's packages take the test suffix, so no inside test makes a `.agent`
    assert!(package.to_string_lossy().ends_with(&microprotocol_util::locations::package_suffix()));
    let vars = env_vars();
    let named = vars.iter().find(|(k, _)| *k == microprotocol_util::locations::MICROAGENT_CONFIG_ENV_VAR);
    assert_eq!(named.map(|(_, v)| v.clone()), Some(package.to_string_lossy().into_owned()));
}

#[test]
fn an_agent_whose_id_another_package_has_refuses_to_start_and_so_does_the_copy() {
    let _fx = Fx::new();
    let fresh = launch(None).unwrap();
    assert_eq!(copy_refusal(&fresh), None);
    let package = microharness_convos::names::package_of(&fresh).unwrap().to_path_buf();
    let copy = package.with_file_name(format!("copy{}", microprotocol_util::locations::package_suffix()));
    std::fs::create_dir_all(copy.join("conversation")).unwrap();
    std::fs::copy(microprotocol_util::locations::package_agent_json(&package), microprotocol_util::locations::package_agent_json(&copy)).unwrap();
    std::fs::copy(fresh.join("meta.json"), copy.join("conversation").join("meta.json")).unwrap();
    store().rescan();
    for (agent, other) in [(&fresh, &copy), (&copy.join("conversation"), &package)] {
        let why = copy_refusal(agent).unwrap_or_default();
        assert!(why.contains(&other.display().to_string()), "{why}");
    }
    // by its folder's name and by its id: the copy refusal naming both packages, not "no agent matching"
    let stamp = microharness_convos::meta::Meta::read(&fresh).stamp().unwrap().to_string();
    for target in ["copy", stamp.as_str()] {
        STDERR_SAID.with(|s| s.borrow_mut().clear());
        let (result, _) = events::intercept(|| launch(Some(target)));
        assert!(matches!(result, Err(Fatal::Code(2))), "{target}");
        let out = STDERR_SAID.with(|s| s.borrow().clone());
        assert!(out.contains("won't start") && !out.contains("no agent matching"), "{target}: {out}");
        assert!(out.contains(&package.display().to_string()) && out.contains(&copy.display().to_string()), "{target}: {out}");
    }
}

#[test]
fn the_copy_refusal_names_the_fix() {
    let _fx = Fx::new();
    let fresh = launch(None).unwrap();
    let package = microharness_convos::names::package_of(&fresh).unwrap().to_path_buf();
    let copy = package.with_file_name(format!("twin{}", microprotocol_util::locations::package_suffix()));
    std::fs::create_dir_all(copy.join("conversation")).unwrap();
    std::fs::copy(fresh.join("meta.json"), copy.join("conversation").join("meta.json")).unwrap();
    store().rescan();
    let why = copy_refusal(&fresh).unwrap_or_default();
    assert!(why.ends_with("; to fix it, ask an agent to run `fx-microharness --new-agent-from-copy PATH` on the copy \
                           (PATH: its package folder)]"), "{why}");
}

#[test]
fn a_copy_with_no_agent_json_is_still_a_copy_at_start() {
    let _fx = Fx::new();
    let fresh = launch(None).unwrap();
    let package = microharness_convos::names::package_of(&fresh).unwrap().to_path_buf();
    let copy = package.with_file_name(format!("adopted{}", microprotocol_util::locations::package_suffix()));
    std::fs::create_dir_all(copy.join("conversation")).unwrap();
    std::fs::copy(fresh.join("meta.json"), copy.join("conversation").join("meta.json")).unwrap(); // its stamp, in the meta alone
    store().rescan();
    let why = copy_refusal(&copy.join("conversation")).unwrap_or_default();
    assert!(why.contains(&package.display().to_string()), "{why}");
}

#[test]
fn follow_package_finds_the_agents_folder_again_by_its_stamp() {
    let _fx = Fx::new();
    let fresh = launch(None).unwrap();
    let package = microharness_convos::names::package_of(&fresh).unwrap().to_path_buf();
    assert_eq!(follow_package(), None); // nothing moved
    let moved = package.parent().unwrap().join(format!("renamed-by-git-mv{}", microprotocol_util::locations::package_suffix()));
    std::fs::rename(&package, &moved).unwrap();
    let (found, out) = events::intercept(follow_package);
    assert_eq!(found, Some(moved.join("conversation")));
    assert_eq!(current_path(), moved.join("conversation"));
    assert!(out.contains("[moved: this agent's folder is now"), "{out}");
}

#[test]
fn follow_package_leaves_the_path_when_the_package_is_gone() {
    let _fx = Fx::new();
    let fresh = launch(None).unwrap();
    let package = microharness_convos::names::package_of(&fresh).unwrap().to_path_buf();
    std::fs::remove_dir_all(&package).unwrap();
    assert_eq!(follow_package(), None);
    assert_eq!(current_path(), fresh);
}

#[test]
fn a_package_moved_while_idle_is_followed_at_the_next_turn_s_start_and_its_home_with_it() {
    let _fx = Fx::new();
    let fresh = launch(None).unwrap();
    crate::workdir::start_at_home(false);
    let old_home = crate::workdir::current();
    assert_eq!(follow_package_at_turn_start(), None); // nothing moved: nothing changes
    assert_eq!(crate::workdir::current(), old_home);
    // moved into another folder between turns (the panel, the Finder, a shell)
    let package = microharness_convos::names::package_of(&fresh).unwrap().to_path_buf();
    let folder = package.parent().unwrap().join("moved-here");
    std::fs::create_dir_all(&folder).unwrap();
    let moved = folder.join(package.file_name().unwrap());
    std::fs::rename(&package, &moved).unwrap();
    let (found, out) = events::intercept(follow_package_at_turn_start);
    assert_eq!(found, Some(moved.join("conversation")));
    assert_eq!(current_path(), moved.join("conversation"));
    assert!(out.contains("[moved: this agent's folder is now"), "{out}");
    let home = crate::workdir::current();
    assert_ne!(home, old_home);
    assert_eq!(home, crate::workdir::home());
    assert!(home.ends_with("moved-here"), "{home}");
}

#[test]
fn a_package_moved_while_idle_leaves_a_working_directory_chosen_elsewhere() {
    let _fx = Fx::new();
    let fresh = launch(None).unwrap();
    let elsewhere = std::path::PathBuf::from(microprotocol_util::locations::microspace_root()).join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    crate::workdir::store("elsewhere");
    let package = microharness_convos::names::package_of(&fresh).unwrap().to_path_buf();
    let folder = package.parent().unwrap().join("moved-here");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::rename(&package, folder.join(package.file_name().unwrap())).unwrap();
    assert!(follow_package_at_turn_start().is_some());
    assert_eq!(crate::workdir::current(), "elsewhere");
}

#[test]
fn a_package_moved_to_another_microspace_is_not_followed_at_a_turn_s_start() {
    let _fx = Fx::new();
    let fresh = launch(None).unwrap();
    let package = microharness_convos::names::package_of(&fresh).unwrap().to_path_buf();
    let other = tempfile::tempdir().unwrap();
    let away = other.path().join(package.file_name().unwrap());
    std::fs::rename(&package, &away).unwrap();
    assert_eq!(follow_package_at_turn_start(), None);
    assert_eq!(current_path(), fresh, "the path stays, so the turn's first write is refused");
    assert!(!fresh.exists(), "nothing is made at the old place");
}

#[test]
fn a_resume_in_another_root_starts_the_claude_core_afresh_and_says_so() {
    let _fx = Fx::new();
    let fresh = launch(None).unwrap();
    let root = microprotocol_util::locations::microspace_root();
    meta::Meta::update(&fresh, |m| m.set_extra(meta::ROOT_KEY, "/elsewhere/old-place")).unwrap();
    std::fs::write(fresh.join("claude-session"), "abc").unwrap();
    let (_, early) = events::intercept(|| check_root(&fresh));
    assert!(!early.contains("[moved:"), "held until recording starts: {early}");
    let (_, out) = events::intercept(say_late_notices);
    assert!(out.contains("[moved: this agent last ran in /elsewhere/old-place; paths there are now under $/]"), "{out}");
    assert!(!fresh.join("claude-session").exists());
    assert_eq!(meta::Meta::read(&fresh).root(), Some(root.as_str()));
}

#[test]
fn a_resume_by_another_path_to_the_same_root_says_nothing() {
    let _fx = Fx::new();
    let fresh = launch(None).unwrap();
    let root = std::path::PathBuf::from(microprotocol_util::locations::microspace_root());
    let link = root.join("root-link");
    std::os::unix::fs::symlink(&root, &link).unwrap();
    meta::Meta::update(&fresh, |m| m.set_extra(meta::ROOT_KEY, &link.to_string_lossy())).unwrap();
    std::fs::write(fresh.join("claude-session"), "abc").unwrap();
    let (_, out) = events::intercept(|| check_root(&fresh));
    assert!(!out.contains("[moved:"), "{out}");
    assert!(fresh.join("claude-session").exists());
}

#[test]
fn a_package_placed_elsewhere_says_where_and_why_once_at_its_next_start() {
    let _fx = Fx::new();
    let fresh = launch(None).unwrap();
    let note = "this agent was the file agent of $/tmp/gen.md; $/tmp/gen.md is not a place for an agent: $/tmp is generated; its home is $/; it is now a folder agent";
    meta::Meta::update(&fresh, |m| m.set_extra(meta::RESUME_NOTE_KEY, note)).unwrap();
    let (_, early) = events::intercept(|| say_resume_note(&fresh));
    assert!(!early.contains("[placed:"), "held until recording starts: {early}");
    let (_, out) = events::intercept(say_late_notices);
    assert!(out.contains(&format!("[placed: {note}]")), "{out}");
    assert!(meta::Meta::read(&fresh).extra(meta::RESUME_NOTE_KEY).is_none());
    let (_, again) = events::intercept(|| {
        say_resume_note(&fresh);
        say_late_notices();
    });
    assert!(!again.contains("[placed:"), "{again}");
}

// 142819: after a rename the package path the tools get (`MICA_MICROAGENT_CONFIG`) named the old folder
#[test]
fn a_renamed_package_agent_names_its_new_package_for_the_tools() {
    let _fx = Fx::new();
    let fresh = launch(None).unwrap();
    let old_package = microharness_convos::names::package_of(&fresh).unwrap().to_path_buf();
    let (done, _) = events::intercept(|| name_as(&current_path(), "new name"));
    assert!(done.is_ok());
    let package = package().expect("still a package agent");
    assert_ne!(package, old_package, "the package moved");
    assert!(package.is_dir() && !old_package.exists());
    let vars = env_vars();
    let named = vars.iter().find(|(k, _)| *k == microprotocol_util::locations::MICROAGENT_CONFIG_ENV_VAR);
    assert_eq!(named.map(|(_, v)| v.clone()), Some(package.to_string_lossy().into_owned()));
    assert_eq!(current_path(), package.join("conversation"));
}

#[test]
fn a_package_renamed_from_outside_is_followed_with_its_tools() {
    let _fx = Fx::new();
    let fresh = launch(None).unwrap();
    let old_package = microharness_convos::names::package_of(&fresh).unwrap().to_path_buf();
    let own = with_current(|c| c.lock_path.clone());
    let done = store().rename(&current_path(), "outside", own.as_deref()).unwrap();
    assert!(done.moved && !old_package.exists());
    let (moved, _) = events::intercept(follow_package);
    assert!(moved.is_some(), "the move was found by its stamp");
    let package = package().expect("still a package agent");
    assert_ne!(package, old_package);
    let vars = env_vars();
    let named = vars.iter().find(|(k, _)| *k == microprotocol_util::locations::MICROAGENT_CONFIG_ENV_VAR);
    assert_eq!(named.map(|(_, v)| v.clone()), Some(package.to_string_lossy().into_owned()));
}

#[test]
fn renaming_a_package_agent_by_its_package_folder_re_points_the_session() {
    let _fx = Fx::new();
    let fresh = launch(None).unwrap();
    let old_package = microharness_convos::names::package_of(&fresh).unwrap().to_path_buf();
    let stamp = microharness_convos::names::stamp_of(&fresh).unwrap();
    let found = find(&stamp).expect("found by its stamp");
    let (done, _) = events::intercept(|| name_as(&found, "by folder"));
    assert!(done.is_ok(), "{done:?}");
    let package = package().expect("still a package agent");
    assert_ne!(package, old_package, "the session follows the package");
    assert!(package.is_dir());
    assert_eq!(current_path(), package.join("conversation"));
}
