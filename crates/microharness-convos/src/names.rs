//! Conversation names: the timezone-aware stamp, the optional slug tail, and
//! the IDs derived from them --- pure functions of a path's name.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use regex::Regex;

fn stamp_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\d{4}-\d\d-\d\d-\d{6}[+-]\d{4}").unwrap())
}

/// a leading portion of a stamp --- '2027', '2027-02', '2027-02-04-140509+0200'
pub fn stamp_prefix_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\d{4}(?:-\d\d){0,2}(?:-\d{6})?(?:[+-]\d{4})?$").unwrap())
}

/// the package folder when `path` is a package's `conversation/` folder (`docs/engineer.agent/conversation`)
pub fn package_of(path: &Path) -> Option<&Path> {
    use microprotocol_util::locations::{package_suffix, PACKAGE_CONVERSATION_DIR};
    if path.file_name()? != PACKAGE_CONVERSATION_DIR {
        return None;
    }
    let package = path.parent()?;
    package.file_name()?.to_str()?.ends_with(package_suffix().as_str()).then_some(package)
}

/// a JSON file as a value; None when it is missing or does not read
fn read_json(file: PathBuf) -> Option<serde_json::Value> {
    serde_json::from_str(&std::fs::read_to_string(file).ok()?).ok()
}

/// the non-empty string at `key` of `value`
fn text_at<'a>(value: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    value.get(key)?.as_str().filter(|s| !s.is_empty())
}

/// a package's stamp: `conversation/meta.json`'s, else `agent.json`'s
fn package_stamp(package: &Path) -> Option<String> {
    use microprotocol_util::locations::{package_agent_json, package_meta};
    let stamp = |file: PathBuf| read_json(file).as_ref().and_then(|v| text_at(v, "stamp")).map(String::from);
    stamp(package_meta(package)).or_else(|| stamp(package_agent_json(package)))
}

/// the slug a folder agent's package answers to: its folder's name (the folder is the name; `name` in `agent.json` and
/// `meta.json` is not read); none for a file agent. An `agent.json` whose stamp is not `meta.json`'s is another agent's
/// (git swapped it) and is not read for that
fn package_name_slug(package: &Path) -> Option<String> {
    use microprotocol_util::locations::{package_agent_json, package_meta, package_slug};
    let meta = read_json(package_meta(package)).filter(|m| text_at(m, "stamp").is_some());
    let meta_stamp = meta.as_ref().and_then(|m| text_at(m, "stamp"));
    let agent = read_json(package_agent_json(package)).filter(|a| match meta_stamp {
        Some(stamp) => text_at(a, "stamp") == Some(stamp),
        None => true,
    });
    let file_agent = match &agent {
        Some(agent) => agent.get("about").is_some_and(|a| a.is_string()),
        None => meta.as_ref().is_some_and(|m| m.get("kind").is_some_and(|k| !k.is_null())),
    };
    if file_agent {
        return None;
    }
    let folder = package.file_name()?.to_str().and_then(package_slug)?;
    Some(slug(folder)).filter(|s| !s.is_empty())
}

/// an agent's name as the stamp-and-slug rules read it: a folder's name for an old agent; for a package's
/// `conversation/` folder `<stamp>[-<slug>]`, made from the package's files (the package's own name is its place, and
/// holds no stamp)
fn name_of(path: &Path) -> String {
    if let Some(package) = package_of(path) {
        let Some(stamp) = package_stamp(package) else { return String::new() };
        return match package_name_slug(package) {
            Some(slug) => format!("{stamp}-{slug}"),
            None => stamp,
        };
    }
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// the name an agent goes by in a message or a lock set: a folder's name for an old agent, `<stamp>[-<slug>]` for a
/// package's `conversation/` folder
pub fn dir_name(path: &Path) -> String {
    name_of(path)
}

/// the leading YYYY-MM-DD-HHMMSS±HHMM of a conversation's name
pub fn stamp_of(path: &Path) -> Option<String> {
    stamp_re().find(&name_of(path)).map(|m| m.as_str().to_string())
}

/// the instant a stamp names (UTC seconds) --- never sort stamps as strings:
/// mixed UTC offsets sort lexicographically by offset, not by when they happened
pub fn stamp_epoch(path: &Path) -> i64 {
    stamp_of(path).and_then(|s| microprotocol_util::clock::parse_stamp(&s)).unwrap_or(i64::MIN)
}

/// a stamp as an RFC 3339 time: `2026-11-15-120431+1100` is
/// `2026-11-15T12:04:31+11:00`
pub fn stamp_iso(stamp: &str) -> Option<String> {
    let found = stamp_re().find(stamp)?.as_str();
    let (date, rest) = (&found[..10], &found[11..]);
    let (hms, zone) = (&rest[..6], &rest[6..]);
    Some(format!("{date}T{}:{}:{}{}:{}", &hms[..2], &hms[2..4], &hms[4..], &zone[..3], &zone[3..]))
}

/// the six-digit time from a conversation's stamp name, e.g. '140509'
pub fn conversation_time(path: &Path) -> String {
    let name = name_of(path);
    let parts: Vec<&str> = name.split('-').collect();
    if parts.len() > 3 {
        microprotocol_util::pyfmt::take_chars(parts[3], 6).to_string()
    } else {
        String::new()
    }
}

/// a conversation's ID: the slug tail when it is named, else the stamp time
pub fn conversation_id(path: &Path) -> String {
    slug_of(path).unwrap_or_else(|| conversation_time(path))
}

/// the slug a named conversation carries after its stamp; None when it has none
pub fn slug_of(path: &Path) -> Option<String> {
    let name = name_of(path);
    let stamp = stamp_of(path)?;
    let tail = name[stamp.len().min(name.len())..].trim_start_matches('-');
    Some(slug(tail)).filter(|s| !s.is_empty())
}

/// the short name of conversation `path` among `all` the conversations of its
/// microspace: its slug if it has one; else the stamp's six-digit time, if no
/// other has the same; else the full stamp
pub fn short_name(path: &Path, all: &[PathBuf]) -> String {
    if let Some(slug) = slug_of(path) {
        return slug;
    }
    let time = conversation_time(path);
    let shared = all.iter().filter(|p| p.as_path() != path && slug_of(p).is_none() && conversation_time(p) == time).count();
    match stamp_of(path) {
        Some(stamp) if time.is_empty() || shared > 0 => stamp,
        _ => time,
    }
}

/// lowercase, non-alphanumerics to hyphens, hyphen runs collapsed, ends trimmed
pub fn slug(name: &str) -> String {
    let lowered = name.to_lowercase();
    let mut out = String::new();
    let mut dash = false;
    for c in lowered.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
            dash = false;
        } else if !dash {
            out.push('-');
            dash = true;
        }
    }
    out.trim_matches('-').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        let p = PathBuf::from("/c/2026-01-03-140509+0100-quick-brown-fox");
        assert_eq!(stamp_of(&p).as_deref(), Some("2026-01-03-140509+0100"));
        assert_eq!(conversation_id(&p), "quick-brown-fox");
        assert_eq!(slug_of(&p).as_deref(), Some("quick-brown-fox"));
        assert_eq!(conversation_id(Path::new("2026-01-03-140509+0100")), "140509");
        assert_eq!(slug_of(Path::new("2026-01-03-140509+0100")), None);
        assert_eq!(slug_of(Path::new("2026-01-03-140509+0100-!!")), None);
        assert_eq!(conversation_time(&p), "140509");
        assert_eq!(slug("  Hello, Wörld!! 2 "), "hello-w-rld-2");
        assert!(stamp_prefix_re().is_match("2026-01-03"));
        assert!(!stamp_prefix_re().is_match("docs"));
        assert!(stamp_epoch(Path::new("2026-01-03-140509+0100")) < stamp_epoch(Path::new("2026-01-03-140509-0100")));
    }

    #[test]
    fn a_stamp_is_an_rfc_3339_time() {
        assert_eq!(stamp_iso("2026-11-15-120431+1100").as_deref(), Some("2026-11-15T12:04:31+11:00"));
        assert_eq!(stamp_iso("2026-11-15-120431-0530-name").as_deref(), Some("2026-11-15T12:04:31-05:30"));
        assert_eq!(stamp_iso("docs"), None);
    }

    #[test]
    fn the_short_name_is_the_slug_then_the_time_then_the_stamp() {
        let named = PathBuf::from("/c/2026-01-03-140509+0100-fox");
        let alone = PathBuf::from("/c/2026-01-04-090000+0100");
        let twin_a = PathBuf::from("/c/2026-01-05-111111+0100");
        let twin_b = PathBuf::from("/c/2026-01-06-111111+0100");
        // a named one beside an unnamed one with the same time does not make it ambiguous
        let same_time_named = PathBuf::from("/c/2026-01-07-090000+0100-other");
        let all = vec![named.clone(), alone.clone(), twin_a.clone(), twin_b.clone(), same_time_named];
        assert_eq!(short_name(&named, &all), "fox");
        assert_eq!(short_name(&alone, &all), "090000");
        assert_eq!(short_name(&twin_a, &all), "2026-01-05-111111+0100");
        assert_eq!(short_name(&twin_b, &all), "2026-01-06-111111+0100");
    }

    /// a package `rel` (the build's suffix) under `root` with these files; its `conversation/` folder
    fn package(root: &Path, rel: &str, agent: Option<&str>, meta: Option<&str>) -> PathBuf {
        let path = root.join(rel.replace(".agent", &microprotocol_util::locations::package_suffix()));
        std::fs::create_dir_all(path.join("conversation")).unwrap();
        if let Some(agent) = agent {
            std::fs::write(path.join("agent.json"), agent).unwrap();
        }
        if let Some(meta) = meta {
            std::fs::write(path.join("conversation").join("meta.json"), meta).unwrap();
        }
        path.join("conversation")
    }

    const A: &str = "2026-11-27-103000+0800";
    const B: &str = "2026-11-27-110000+0800";

    #[test]
    fn a_package_answers_to_its_folders_name_whatever_agent_json_and_meta_json_say() {
        let dir = tempfile::tempdir().unwrap();
        let agent = |stamp: &str, name: &str| format!(r#"{{"format":"fx-agent","version":1,"stamp":"{stamp}","name":"{name}"}}"#);
        // a swapped agent.json and a meta.json name: neither is read, the folder is the name
        let swapped = package(dir.path(), "engineer.agent", Some(&agent(A, "reviewer")), Some(&format!(r#"{{"stamp":"{B}","name":"other"}}"#)));
        assert_eq!(dir_name(&swapped), format!("{B}-engineer"));
        // a stale name in agent.json and meta.json: the folder's name still
        let renamed = package(dir.path(), "tester.agent", Some(&agent(B, "old")), Some(&format!(r#"{{"stamp":"{B}","name":"older"}}"#)));
        assert_eq!(dir_name(&renamed), format!("{B}-tester"));
        // no name anywhere: the folder's name, `new-agent` for a nameless start
        let unnamed = package(dir.path(), "new-agent.agent", Some(&format!(r#"{{"format":"fx-agent","version":1,"stamp":"{A}"}}"#)), None);
        assert_eq!(dir_name(&unnamed), format!("{A}-new-agent"));
        // no stamp in meta: agent.json's stamp, the folder's name
        let old = package(dir.path(), "x.agent", Some(&agent(A, "writer")), Some("{}"));
        assert_eq!(dir_name(&old), format!("{A}-x"));
        // a folder renamed by hand answers to its new name
        let from = dir.path().join(format!("x{}", microprotocol_util::locations::package_suffix()));
        std::fs::rename(&from, dir.path().join(format!("y{}", microprotocol_util::locations::package_suffix()))).unwrap();
        assert_eq!(dir_name(&dir.path().join(format!("y{}", microprotocol_util::locations::package_suffix())).join("conversation")), format!("{A}-y"));
        // a file agent answers to no name
        let file = package(dir.path(), "notes.md.agent", Some(&format!(r#"{{"format":"fx-agent","version":1,"stamp":"{A}","about":"notes.md"}}"#)), None);
        assert_eq!(dir_name(&file), A);
    }
}
