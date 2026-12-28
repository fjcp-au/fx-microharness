//! `fx-microharness --check-data [--microspace PATH]...`: every file MICA reads,
//! in every location, checked against the current format; read-only (nothing
//! is written, locked or moved). It prints one JSON line per file that can't be
//! read, `{"path": ..., "reason": ...}`, and exits 0 when all is current, 1
//! when it listed anything, 2 when the check itself failed. The installer runs
//! it and archives what it lists (docs/fresh-install-design.md in
//! fx-agents-arch); the same check runs at startup, which refuses on a finding
//! outside the agents' folders and only names one inside them (an agent that does not
//! read costs that agent, never the microspace). A folder holding only the claude
//! core's `claude-session` is no agent's record and is never a finding.
//!
//! What it covers:
//!
//! - the user level: `credentials.toml`, the two user tier files, and the
//!   state file MICA reads (`usage-limits.json`)
//! - each microspace: its two tier files and the merged tables, and every
//!   agent's `meta.json` and current segment (an old flat
//!   `.json` agent file is listed too). Only `agents/` is read: an un-upgraded `convos/` lists nothing (the
//!   installer runs this before installing, and would otherwise archive every agent)
//!
//! The microspaces are the ones given with `--microspace`, or with none given
//! the current directory's (when it is one). Other microspaces are not checked: MICA
//! keeps no list of the ones it has opened.

use std::path::{Path, PathBuf};

use microharness_config::config::{self, Fallible, Fatal};
use microharness_convos::{names, store, store::AGENTS_DIR, Meta};
use microprotocol::segment;
use microprotocol_util::datacheck::{self, DataFinding};

use crate::cores::limits::store as limits;

pub const USAGE: &str = "usage: fx-microharness --check-data [--microspace PATH]...";

/// one conversation's files: its `meta.json` (MICA's own) and its current
/// segment (mitp's check)
fn conversation(path: &Path, findings: &mut Vec<DataFinding>) {
    if let Err(e) = Meta::load(path) {
        findings.push(DataFinding::new(path.join(microharness_convos::meta::META_FILE), e.to_string()));
    }
    findings.extend(segment::check_conversation(path));
}

/// the conversations under `convos`: each one's files, and a flat file named
/// like a conversation (the old format) as a finding
fn conversations(convos: &Path, findings: &mut Vec<DataFinding>) -> Result<(), String> {
    let entries = match std::fs::read_dir(convos) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("{}: {e}", convos.display())),
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| names::stamp_of(p).is_some()).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            // a folder holding only the claude core's session file is no agent's record (a ghost, or a core's stray
            // write): there is nothing in it to read, and it is never a finding
            if !store::holds_only_session(&path) {
                conversation(&path, findings);
            }
        } else {
            findings.push(DataFinding::new(&path, "a conversation file in the old flat format: conversations are directories"));
        }
    }
    Ok(())
}

/// the files MICA keeps in `$(user-state)/` and reads back
fn state(findings: &mut Vec<DataFinding>) {
    let usage = limits::path();
    if let Err(reason) = limits::check(&usage) {
        findings.push(DataFinding::new(usage, reason));
    }
}

/// the two walks, in one place: the config's tiers (the user level's with the
/// microspace's, merged) and every conversation's segment
fn walks(dotdir: Option<&Path>, convos: &Path, with_config: bool, findings: &mut Vec<DataFinding>) -> Result<(), String> {
    if with_config {
        findings.extend(config::check_data::check(dotdir));
    }
    conversations(convos, findings)
}

/// every finding for the user level and `roots` (microspace roots; one with no
/// `.microspace/` is skipped)
pub fn check(roots: &[PathBuf]) -> Result<Vec<DataFinding>, String> {
    let mut findings = Vec::new();
    state(&mut findings);
    findings.extend(config::check_data::check(None));
    for root in roots {
        let dotdir = root.join(".microspace");
        if dotdir.is_dir() {
            walks(Some(&dotdir), &dotdir.join(AGENTS_DIR), true, &mut findings)?;
        }
    }
    Ok(once_each(findings))
}

/// a file every walk sees (a user tier) is listed once
fn once_each(mut findings: Vec<DataFinding>) -> Vec<DataFinding> {
    let mut seen = std::collections::BTreeSet::new();
    findings.retain(|f| seen.insert((f.path.clone(), f.reason.clone())));
    findings
}

/// the findings as the lines `--check-data` prints
pub fn lines(findings: &[DataFinding]) -> Vec<String> {
    findings.iter().map(DataFinding::line).collect()
}

/// the session's own check at startup: the user level and this microspace
/// (its `dotdir`; an anonymous session's is the state dir's, with
/// no tiers of its own). `with_config` is off in safe mode, where the config's findings are
/// reported by the config load itself
pub fn startup(dotdir: &Path, anonymous: bool, with_config: bool) -> Result<Vec<DataFinding>, String> {
    let mut findings = Vec::new();
    state(&mut findings);
    walks((!anonymous).then_some(dotdir), &dotdir.join(AGENTS_DIR), with_config, &mut findings)?;
    Ok(once_each(findings))
}

/// the findings split into the ones that refuse a start and the ones that do not: a finding inside one agent's folder
/// (under `agents`) costs that agent, never the microspace --- the session skips the folder (and says so), and the
/// agent stays out of the way of a resume (an agent that does not read is refused at its launch, not at startup)
pub fn split_agent_findings(findings: Vec<DataFinding>, agents: &Path) -> (Vec<DataFinding>, Vec<DataFinding>) {
    findings.into_iter().partition(|f| !f.path.starts_with(agents))
}

/// what the session says of a folder it skipped
pub fn skipped_lines(skipped: &[DataFinding]) -> Vec<String> {
    skipped.iter().map(|f| format!("fx-microharness: note: an agent file it cannot read, left alone and skipped: {} ({})", f.path.display(), f.reason)).collect()
}

/// the refusal a startup finding makes
pub fn refusal(findings: &[DataFinding]) -> Fatal {
    let mut text = lines(findings).join("\n");
    // a link the user has not declared is no old format: the line to add is the whole hint
    if findings.iter().all(|f| f.reason.contains("which is not declared")) {
        return Fatal::Message(text);
    }
    text.push_str(&format!(
        "\n\nerror: fx-microharness reads only the current format of its data, and can't read the files above. Run \
         fx-agents-install, which archives them and installs the current release; or start safe mode ({} --safe-mode) \
         to look at them with MICA's help",
        config::safe_mode::UI_BIN));
    Fatal::Message(text)
}

/// the command: `args` follow `--check-data`
pub fn main(args: &[String]) -> Fallible<i32> {
    // (the merged [toolbox] expands `$/` against the launch directory)
    microprotocol_util::freeze_microspace(None);
    let mut roots = Vec::new();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let value = match arg.as_str() {
            "--microspace" => rest.next().cloned(),
            other => other.strip_prefix("--microspace=").map(String::from),
        };
        match value {
            Some(path) => roots.push(PathBuf::from(path)),
            None => {
                eprintln!("{USAGE}");
                return Ok(datacheck::EXIT_FAILED);
            }
        }
    }
    if roots.is_empty() {
        let here = std::env::current_dir().ok().and_then(|d| d.canonicalize().ok());
        roots.extend(here.filter(|d| d.join(".microspace").is_dir()));
        roots.sort();
        roots.dedup();
    }
    Ok(datacheck::run(|| check(&roots), &mut std::io::stdout(), &mut std::io::stderr()))
}

#[cfg(test)]
mod tests;
