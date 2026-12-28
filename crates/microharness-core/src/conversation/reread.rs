//! A stub for a `read-file` re-read of the same range, unchanged: the text is
//! already in the model's context, so a short note takes its place.
//!
//! Keyed by the resolved path and every argument that selects what is read (`offset`, `limit`, `lines`,
//! `pattern`, `context`, `rev`), all but `force`. With `rev` the key holds a name, not a commit, so a repeat
//! is stubbed only when the text's hash matches too, as it is for every key: a moved branch reads afresh. The record is the
//! current segment's: a compaction (a new segment), a fresh core (a switch
//! or a restart) starts it over, since the earlier text is no longer in
//! context. A write or an edit changes the file, so the next read differs and
//! comes through in full.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use microprotocol as tp;
use regex::Regex;
use serde_json::{Map, Value};

use super::in_context;
use microharness_events::record;

/// the resolved path, `offset`, `limit`, and the selectors the model gave (`lines`, `pattern`, `context`, `rev`) as compact JSON
type Key = (PathBuf, i64, i64, String);

#[derive(Default)]
struct Seen {
    segment: Option<PathBuf>,
    /// read-file calls so far in this context
    calls:   u64,
    /// per range: the hash of the text last returned, and the call that did
    reads:   HashMap<Key, (u64, u64)>,
}

static SEEN: Mutex<Option<Seen>> = Mutex::new(None);

/// a core started: nothing it holds was read in this session
pub fn core_started() {
    *SEEN.lock().expect("reread lock") = None;
}

fn sha_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"sha=([0-9a-f]{12})").unwrap())
}

fn hash(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

fn is_error(text: &str) -> bool {
    let text = text.trim_start();
    text.starts_with("error") || text.starts_with("declined")
}

/// the stub for this `read-file` result when it repeats, unchanged, a read
/// still in context; else None (the result goes on as it is). Any other tool,
/// a failed read, a `force` argument: None
pub fn stub(tool: &str, args: &Map<String, Value>, text: &str) -> Option<String> {
    if tool.strip_suffix("-unsandboxed").unwrap_or(tool) != "read-file" || is_error(text) {
        return None;
    }
    let key = (
        in_context::resolve_tool_path(&tp::arg_str(args, "path")),
        tp::arg(args, "offset").and_then(Value::as_i64).unwrap_or(1),
        tp::arg(args, "limit").and_then(Value::as_i64).unwrap_or(tp::READ_FILE_PAGE),
        selectors(args),
    );
    note(record::segment_path(), key, text, tp::flag(args, "force"))
}

/// the selectors the model gave, as the toolbox is sent them (none: the empty string)
fn selectors(args: &Map<String, Value>) -> String {
    let given = crate::tools::given_selectors(args);
    if given.is_empty() { String::new() } else { Value::Object(given).to_string() }
}

fn note(segment: Option<PathBuf>, key: Key, text: &str, force: bool) -> Option<String> {
    let mut guard = SEEN.lock().expect("reread lock");
    let seen = guard.get_or_insert_with(Seen::default);
    if seen.segment != segment {
        *seen = Seen { segment, ..Seen::default() };
    }
    seen.calls += 1;
    let now = hash(text);
    let earlier = seen.reads.get(&key).copied();
    if earlier.is_none_or(|(h, _)| h != now) || force {
        seen.reads.insert(key, (now, seen.calls));
        return None;
    }
    let (_, call) = earlier.expect("checked above");
    let sha = sha_re().captures(text.lines().next().unwrap_or("")).map(|c| format!(", sha {}", &c[1])).unwrap_or_default();
    Some(format!("unchanged since your read-file call {call} of this range (this is call {}{sha}): its text is above in your context. \
                  To see it again anyway, read a different range (other `lines` or a different `pattern`), or pass `force`.", seen.calls))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(p: &str) -> Key {
        (PathBuf::from(p), 1, 500, String::new())
    }

    /// the state is process-wide: one test walks every case
    #[test]
    fn a_repeat_is_stubbed_until_something_changes() {
        core_started();
        let seg = Some(PathBuf::from("/s/one"));
        let head = "/a/b.md --- 3 lines, sha=0123456789ab\n1\ta\n";
        assert_eq!(note(seg.clone(), key("/a/b.md"), head, false), None);
        let stub = note(seg.clone(), key("/a/b.md"), head, false).unwrap();
        assert!(stub.starts_with("unchanged since your read-file call 1 of this range (this is call 2, sha 0123456789ab)"), "{stub}");
        // another range, another file: read in full
        assert_eq!(note(seg.clone(), (PathBuf::from("/a/b.md"), 1, 501, String::new()), head, false), None);
        // other selectors, another read: in full; the same again, a stub
        let by = |s: &str| (PathBuf::from("/a/b.md"), 1, 500, s.to_string());
        assert_eq!(note(seg.clone(), by(r#"{"lines":"1-2"}"#), head, false), None);
        assert_eq!(note(seg.clone(), by(r#"{"lines":"3-4"}"#), head, false), None);
        assert_eq!(note(seg.clone(), by(r#"{"pattern":"a"}"#), head, false), None);
        assert!(note(seg.clone(), by(r#"{"lines":"1-2"}"#), head, false).is_some());
        // a revision is a name: the same name with other text (the branch moved) is read in full
        assert_eq!(note(seg.clone(), by(r#"{"rev":"main"}"#), head, false), None);
        assert_eq!(note(seg.clone(), by(r#"{"rev":"main"}"#), "/a/b.md --- 3 lines, sha=111111111111\n1\tz\n", false), None);
        assert!(note(seg.clone(), by(r#"{"rev":"main"}"#), "/a/b.md --- 3 lines, sha=111111111111\n1\tz\n", false).is_some());
        // a fresh start, so the walk below counts its calls from 1 (see `call 6`)
        core_started();
        assert_eq!(note(seg.clone(), key("/a/b.md"), head, false), None);
        assert!(note(seg.clone(), key("/a/b.md"), head, false).is_some());
        assert_eq!(note(seg.clone(), (PathBuf::from("/a/b.md"), 1, 501, String::new()), head, false), None);
        assert_eq!(note(seg.clone(), key("/a/c.md"), head, false), None);
        // the content changed: in full, and then that is the one to repeat
        let edited = "/a/b.md --- 3 lines, sha=ffffffffffff\n1\tb\n";
        assert_eq!(note(seg.clone(), key("/a/b.md"), edited, false), None);
        assert!(note(seg.clone(), key("/a/b.md"), edited, false).unwrap().contains("call 6"));
        // force gives the text
        assert_eq!(note(seg.clone(), key("/a/b.md"), edited, true), None);
        // a compaction (a new segment) starts over
        assert_eq!(note(Some(PathBuf::from("/s/two")), key("/a/b.md"), edited, false), None);
        assert!(note(Some(PathBuf::from("/s/two")), key("/a/b.md"), edited, false).is_some());
        // a fresh core starts over
        core_started();
        assert_eq!(note(Some(PathBuf::from("/s/two")), key("/a/b.md"), edited, false), None);
        // no sha line: no sha in the stub
        assert_eq!(note(None, key("/x"), "plain", false), None);
        assert!(!note(None, key("/x"), "plain", false).unwrap().contains("sha"));
    }

    /// a compaction the core made on its own (Claude Code's, auto or `/compact`)
    /// reaches the record as `compacted`, which opens a new segment: the next
    /// read of the same range is in full, as the old text is gone from context
    #[test]
    fn a_compaction_the_core_made_starts_over() {
        use crate::ui::slash_commands::tests::{Fx, STAMP_A};
        let fx = Fx::new();
        let conversation = fx.convos().join(STAMP_A);
        record::create(&conversation).unwrap();
        crate::conversation::set_current_path(conversation);
        core_started();
        let mut args = Map::new();
        args.insert("path".into(), Value::from("/a/b.md"));
        let text = "/a/b.md --- 1 lines, sha=0123456789ab\n1\ta\n";
        assert_eq!(stub("read-file", &args, text), None);
        assert!(stub("read-file", &args, text).is_some());
        let lead_in = "This session is being continued from a previous conversation that ran out of context.\n\nSummary: ...";
        record::compacted(lead_in, "claude", 0, None, None);
        assert_eq!(stub("read-file", &args, text), None, "the text is no longer in context");
        assert!(stub("read-file", &args, text).is_some());
    }

    #[test]
    fn only_a_good_read_file_result_is_considered() {
        let args = Map::new();
        assert_eq!(stub("run-shell", &args, "x"), None);
        assert_eq!(stub("read-file", &args, "error: no such file"), None);
        assert_eq!(stub("read-file", &args, "declined"), None);
    }
}
