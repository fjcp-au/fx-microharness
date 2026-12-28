//! the symlink warning of an unsandboxed call's approval (S5): a path argument that reaches its file
//! through a link is shown, in red, with the real path (`→ <real path>`), and the human's five-minute pass
//! never covers such a call --- he reads where it really goes, each time
//!
//! Only a link a command could have made counts: one owned by root (`/tmp`, `/var`, `/etc` on macOS) is the system's, and one at or
//! above the conversation's folder, the home folder or the microspace root is where those roots are, so neither is said. Paths in a
//! command string (`run-shell`) are not looked at: only the arguments that name a path (the keys in `PATH_KEYS`, or a
//! value that starts like a path); a relative value under any other key is not checked, which is enough for a warning.

use std::collections::BTreeMap;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use microharness_events::events::{self, Event};

/// the argument names that hold a path, in a file tool's or a script's arguments
const PATH_KEYS: &[&str] = &["path", "to", "from", "file", "dir", "directory", "source", "destination", "target", "src", "dest", "paths"];

/// a path argument as typed, and the real path it reaches
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Linked {
    pub typed: String,
    pub real: PathBuf,
}

impl Linked {
    /// the line shown above the approval
    pub fn line(&self) -> String {
        let typed = escape(&self.typed);
        let real = escape(&self.real.to_string_lossy());
        format!("[symlink: {typed} → {real}]")
    }
}

/// the longest a path is shown at in the line: a link's name and target are strings an agent chose
const SHOWN: usize = 300;

/// control and direction-changing characters made visible (as `escape_debug` does), so a path cannot rewrite the line;
/// a path cut short ends in `...`
fn escape(text: &str) -> String {
    let text = text.escape_debug().to_string();
    match text.char_indices().nth(SHOWN) {
        Some((at, _)) => format!("{}...", &text[..at]),
        None => text,
    }
}

/// whether a string value of an argument that is not a known path key still reads as a path (the rooted forms the file tools take too)
fn looks_like_path(value: &str) -> bool {
    ["/", "~/", "./", "../", "$/", "$("].iter().any(|start| value.starts_with(start))
}

/// where a call's paths are read from: the conversation's folder, the home folder, the roots whose own links do not count, and the
/// environment the rooted forms (`$/`, `$(tmp)/`) expand against
pub(super) struct Where {
    pub cwd: PathBuf,
    pub home: PathBuf,
    pub roots: Vec<PathBuf>,
    pub env: BTreeMap<String, String>,
}

impl Where {
    /// the conversation's folder and the home folder as they are now, with the loaded config's environment
    fn here() -> Where {
        let cwd = PathBuf::from(crate::workdir::current());
        let home = microprotocol_util::home_dir();
        let env = microharness_config::config::environ();
        let mut roots = vec![cwd.clone(), home.clone()];
        roots.extend([&cwd, &home].iter().filter_map(|p| std::fs::canonicalize(p).ok()));
        roots.extend(env.get("MICA_MICROSPACE_ROOT").map(PathBuf::from));
        Where { cwd, home, roots, env }
    }
}

/// the path arguments of a call that reach their file through a link, resolved where `at` says;
/// a string anywhere in the arguments counts when its key names a path or it starts like one
pub(super) fn linked_paths(args: &Map<String, Value>, at: &Where) -> Vec<Linked> {
    let mut found = Vec::new();
    for (key, value) in args {
        collect(key, value, at, &mut found);
    }
    found
}

fn collect(key: &str, value: &Value, at: &Where, found: &mut Vec<Linked>) {
    match value {
        Value::String(text) if !text.is_empty() && (PATH_KEYS.contains(&key) || looks_like_path(text)) => {
            if let Some(real) = through_a_link(text, at) {
                found.push(Linked { typed: text.clone(), real });
            }
        }
        Value::Array(items) => items.iter().for_each(|v| collect(key, v, at, found)),
        Value::Object(map) => map.iter().for_each(|(k, v)| collect(k, v, at, found)),
        _ => {}
    }
}

/// a link in `path` that a command could have made: one not owned by root, and not at or above a root of `at`
fn has_a_planted_link(path: &Path, at: &Where) -> bool {
    let mut prefix = PathBuf::new();
    path.components().any(|part| {
        prefix.push(part);
        matches!(part, std::path::Component::Normal(_)) && !at.roots.iter().any(|root| root.starts_with(&prefix))
            && prefix.symlink_metadata().is_ok_and(|m| m.file_type().is_symlink() && m.uid() != 0)
    })
}

/// the real path of `typed` when it reaches it through a link a command could have made
fn through_a_link(typed: &str, at: &Where) -> Option<PathBuf> {
    // a rooted form (`$/x`, `$(tmp)/x`) goes the way the file tools take it; one that does not expand is left as typed
    let expanded = if typed.starts_with("$/") || typed.starts_with("$(") {
        microprotocol_sandbox::policy::expand_placeholders(typed, &at.env).unwrap_or_else(|_| typed.to_string())
    } else {
        typed.to_string()
    };
    let joined = if let Some(rest) = expanded.strip_prefix("~/") {
        at.home.join(rest)
    } else if Path::new(&expanded).is_absolute() {
        PathBuf::from(&expanded)
    } else {
        // relative to the conversation's directory, itself taken as it really is
        std::fs::canonicalize(&at.cwd).unwrap_or_else(|_| at.cwd.clone()).join(&expanded)
    };
    let lexical = microprotocol_util::normpath(&joined);
    // the kernel's own reading first (a `..` after a link goes back from the link's target), else the
    // non-strict one, for a path whose tail does not exist yet
    let real = std::fs::canonicalize(&joined).unwrap_or_else(|_| microprotocol_util::realpath(&joined));
    (real != lexical && has_a_planted_link(&joined, at)).then_some(real)
}

/// say each linked path in red, above the approval; whether there was any
pub(super) fn say_links(args: &Map<String, Value>) -> bool {
    let linked = linked_paths(args, &Where::here());
    for link in &linked {
        events::emit(Event::Notice { text: link.line(), voice: events::Voice::Harness, blank_after: false, separate: false,
                                     severity: events::Severity::Error });
    }
    !linked.is_empty()
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use serde_json::json;

    use super::*;

    fn args(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap()
    }

    fn at(root: &Path) -> Where {
        Where { cwd: root.to_path_buf(), home: root.to_path_buf(), roots: Vec::new(), env: BTreeMap::new() }
    }

    fn world() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir_all(root.join("real")).unwrap();
        std::fs::write(root.join("real/file.txt"), "x").unwrap();
        symlink(root.join("real"), root.join("link")).unwrap();
        symlink(root.join("real/file.txt"), root.join("flink")).unwrap();
        (dir, root)
    }

    #[test]
    fn a_plain_path_is_not_linked() {
        let (_dir, root) = world();
        let a = args(json!({"path": root.join("real/file.txt").to_string_lossy()}));
        assert!(linked_paths(&a, &at(&root)).is_empty());
    }

    #[test]
    fn a_path_through_a_system_link_is_not_linked() {
        // `/tmp`, `/var` and `/etc` lead into `/private` on macOS (links owned by root), and are real folders elsewhere
        let (_dir, root) = world();
        for typed in ["/tmp", "/tmp/new.txt", "/var/folders", "/etc/hosts"] {
            assert!(linked_paths(&args(json!({"path": typed})), &at(&root)).is_empty(), "{typed}");
        }
    }

    #[test]
    fn a_link_at_or_above_a_root_is_where_the_root_is_and_one_below_it_is_not() {
        let (_dir, root) = world();
        let mut here = at(&root);
        here.roots = vec![root.join("link")];
        assert!(linked_paths(&args(json!({"path": root.join("link/file.txt").to_string_lossy()})), &here).is_empty());
        assert_eq!(linked_paths(&args(json!({"path": root.join("flink").to_string_lossy()})), &here).len(), 1);
    }

    #[test]
    fn a_rooted_form_is_expanded_before_it_is_looked_at() {
        let (_dir, root) = world();
        let mut here = at(&root);
        here.env.insert("MICA_MICROSPACE_ROOT".into(), root.to_string_lossy().into_owned());
        let found = linked_paths(&args(json!({"path": "$/link/file.txt"})), &here);
        assert_eq!(found, vec![Linked { typed: "$/link/file.txt".into(), real: root.join("real/file.txt") }]);
        // as a string that only starts like a path, in an argument with another key
        assert_eq!(linked_paths(&args(json!({"arguments": {"x": "$/flink"}})), &here).len(), 1);
        assert!(linked_paths(&args(json!({"path": "$/real/file.txt"})), &here).is_empty());
    }

    #[test]
    fn a_path_through_a_directory_link_shows_the_real_path() {
        let (_dir, root) = world();
        let typed = root.join("link/file.txt");
        let a = args(json!({"path": typed.to_string_lossy()}));
        let found = linked_paths(&a, &at(&root));
        assert_eq!(found, vec![Linked { typed: typed.to_string_lossy().into(), real: root.join("real/file.txt") }]);
        assert!(found[0].line().contains("→"));
    }

    #[test]
    fn a_file_link_is_followed_and_a_relative_path_is_taken_from_the_cwd() {
        let (_dir, root) = world();
        let a = args(json!({"path": "flink"}));
        assert_eq!(linked_paths(&a, &at(&root))[0].real, root.join("real/file.txt"));
    }

    #[test]
    fn a_home_path_is_expanded() {
        let (_dir, root) = world();
        let a = args(json!({"path": "~/flink"}));
        assert_eq!(linked_paths(&a, &at(&root))[0].real, root.join("real/file.txt"));
    }

    #[test]
    fn a_dotdot_after_a_link_is_read_the_kernel_way() {
        let (_dir, root) = world();
        let typed = root.join("link/../flink");
        let a = args(json!({"path": typed.to_string_lossy()}));
        assert_eq!(linked_paths(&a, &at(&root)).len(), 1);
    }

    #[test]
    fn a_missing_tail_under_a_link_is_still_shown() {
        let (_dir, root) = world();
        let a = args(json!({"path": root.join("link/new.txt").to_string_lossy()}));
        assert_eq!(linked_paths(&a, &at(&root))[0].real, root.join("real/new.txt"));
    }

    #[test]
    fn a_string_in_a_nested_argument_that_starts_like_a_path_counts_and_other_text_does_not() {
        let (_dir, root) = world();
        let a = args(json!({"arguments": {"files": [root.join("flink").to_string_lossy()], "note": "flink"}}));
        assert_eq!(linked_paths(&a, &at(&root)).len(), 1);
    }

    #[test]
    fn a_control_character_cannot_rewrite_the_line() {
        let link = Linked { typed: "a\nb".into(), real: PathBuf::from("/x\r") };
        assert!(!link.line().contains('\n') && !link.line().contains('\r'));
    }

    #[test]
    fn a_direction_override_cannot_reorder_the_line_and_a_long_path_is_cut_with_dots() {
        let link = Linked { typed: "a\u{202e}b".into(), real: PathBuf::from(format!("/{}", "x".repeat(400))) };
        let line = link.line();
        assert!(!line.contains('\u{202e}') && line.contains("\\u{202e}"), "{line}");
        assert!(line.contains("...") && line.len() < 400, "{line}");
    }
}
