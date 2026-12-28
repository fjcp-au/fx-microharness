//! The microspace's `.gitignore`, kept in step with the files the harness
//! keeps for one machine (docs/config-hierarchy-design.md, "The ignore list").
//!
//! - **The repair,** at session start: the lines of [`LOCAL_LINES`] the
//!   microspace's `.microspace/.gitignore` lacks are appended, once, and the
//!   session says so. Nothing is reordered or removed. A `.gitignore` with none
//!   of the harness's own lines is somebody else's file: it is left alone, with
//!   a warning. A microspace outside a git work tree, or one the enclosing
//!   repository itself ignores (nothing in it could be committed), is left alone
//!   silently.
//! - **The finding,** for `--check`: any `.local` file or directory under
//!   `.microspace/` that git does not ignore.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// the lines the harness's `.gitignore` template lists for this machine's own
/// files, in the order they are appended
pub const LOCAL_LINES: &[&str] = &[
    "/config.local.toml",
    "/AGENTS.local.md",
    "/MEMORY.local.md",
    "/SYSTEM-PROMPT.local.md",
    "/rules.local/",
    "/skills.local/",
    "/safe-scripts.local/",
    "/unsafe-scripts.local/",
    "/reported-scripts.local/",
    "/agents/",
];

/// the template's other lines: not repaired, but they show a file is the harness's own
const OTHER_LINES: &[&str] = &["/secrets/", "/claude/"];

/// the directories under `.microspace/` that hold no config of the user's, so a
/// `.local` search stays out of them
const SKIPPED_DIRS: &[&str] = &["agents", "convos", "transfer", "claude", "tmp", "mail", "secrets", ".git"];

/// a line as git sees its pattern, for comparing: no blanks, no leading or trailing `/`
fn key(line: &str) -> &str {
    line.trim().trim_matches('/')
}

/// the [`LOCAL_LINES`] that `text` (a `.gitignore`) does not list, in their order
pub fn missing(text: &str) -> Vec<&'static str> {
    let present: Vec<&str> = text.lines().map(key).collect();
    LOCAL_LINES.iter().copied().filter(|l| !present.contains(&key(l))).collect()
}

/// does `text` carry any line of the harness's own template
fn has_own_lines(text: &str) -> bool {
    text.lines().map(key).any(|l| LOCAL_LINES.iter().chain(OTHER_LINES).any(|own| key(own) == l))
}

/// is `dir` inside a git work tree (a `.git` in it or above) that does not itself ignore `dir`
fn in_work_tree(dir: &Path) -> bool {
    dir.ancestors().any(|d| d.join(".git").exists()) && ignored(dir, dir) != Some(true)
}

/// what the session-start repair did
#[derive(Debug, PartialEq)]
pub enum Repair {
    /// nothing to do: every line is there, or there is no git work tree
    Current,
    /// these lines were appended
    Appended(Vec<&'static str>),
    /// the file was left alone, for this reason
    Left(String),
}

/// append to `dotdir`'s `.gitignore` the lines it lacks (never reordering or removing any)
pub fn repair(dotdir: &Path) -> Repair {
    if !in_work_tree(dotdir) {
        return Repair::Current;
    }
    let file = dotdir.join(".gitignore");
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Repair::Left(format!("{} does not exist, so this machine's own files (*.local.*) could be committed", file.display()));
        }
        Err(e) => return Repair::Left(format!("{} can't be read ({e})", file.display())),
    };
    let lacking = missing(&text);
    if lacking.is_empty() {
        return Repair::Current;
    }
    if !has_own_lines(&text) {
        return Repair::Left(format!("{} lists none of the harness's own lines, so it is left as it is; add these to keep this \
                                     machine's files out of git: {}", file.display(), lacking.join(" ")));
    }
    let mut out = text;
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    for line in &lacking {
        out.push_str(line);
        out.push('\n');
    }
    match std::fs::write(&file, out) {
        Ok(()) => Repair::Appended(lacking),
        Err(e) => Repair::Left(format!("{} can't be written ({e}); it lacks: {}", file.display(), lacking.join(" "))),
    }
}

/// the session-start notice for a repair's outcome: its text and whether it is a warning
pub fn notice(dotdir: &Path, repair: &Repair) -> Option<(String, bool)> {
    match repair {
        Repair::Current => None,
        Repair::Appended(lines) => Some((format!("added to {}, which keeps this machine's own files out of git: {}",
                                                dotdir.join(".gitignore").display(), lines.join(" ")), false)),
        Repair::Left(why) => Some((why.clone(), true)),
    }
}

/// a `.local` name: `x.local`, or `x.local.y` (`config.local.toml`, `rules.local`)
fn is_local(name: &str) -> bool {
    name.ends_with(".local") || name.contains(".local.")
}

/// the `.local` files and directories under `dir`, a directory of that name not searched
fn local_entries(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
    paths.sort();
    for path in paths {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if is_local(&name) {
            out.push(path);
        } else if path.is_dir() && !path.is_symlink() && !SKIPPED_DIRS.contains(&name.as_str()) {
            local_entries(&path, out);
        }
    }
}

/// does git ignore `path`: Some(answer), or None when git can't say (no git, no work tree)
pub(crate) fn ignored(dotdir: &Path, path: &Path) -> Option<bool> {
    let status = Command::new("git").arg("-C").arg(dotdir).args(["check-ignore", "-q", "--"]).arg(path)
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().ok()?;
    match status.code() {
        Some(0) => Some(true),
        Some(1) => Some(false),
        _ => None,
    }
}

/// the `.local` files and directories under `dotdir` that git does not ignore (none
/// when git can't be asked)
pub fn unignored_local(dotdir: &Path) -> Vec<PathBuf> {
    if !in_work_tree(dotdir) {
        return Vec::new();
    }
    let mut found = Vec::new();
    local_entries(dotdir, &mut found);
    found.into_iter().filter(|p| ignored(dotdir, p) == Some(false)).collect()
}

#[cfg(test)]
mod tests;
