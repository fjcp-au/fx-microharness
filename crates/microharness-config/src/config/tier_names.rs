//! The rename of the tiers (docs/model-tiers.md): `small` became `medium` and `tiny` became `small`, so that a tier names
//! the size of the model (Opus is `large`, Sonnet `medium`, Haiku `small`) and no agent changes model by the rename.
//!
//! An agent's pin is renamed once, at its first start (`microharness-core`'s `model_tiers::migrate_tier_names`). The config
//! files are renamed here, once, before they are loaded: the config's `[inference] tier`, and the keys of a `tiers` table
//! (a name remapped to another model keeps its model). A file is edited as text, so its comments and layout stay; a file
//! that was edited carries a comment line, so a copy of it that reaches another machine is not renamed twice, and every
//! file looked at is listed in a state file, so a `small` written after the rename (it means Haiku now) is never moved.
//!
//! A file is read and rewritten through a handle on its folder (`microharness_convos::confined`): a link at the file is not
//! followed (the file is left as it is, with a warning), the new text goes into a new file made with `O_EXCL | O_NOFOLLOW`
//! under a random name, with the old file's mode, and is renamed over the old one. The new text is written only if it parses
//! and equals the old text's tree with the tier names renamed; otherwise the file is left as it is, with a warning that names
//! the old names left in it.

use std::collections::hash_map::RandomState;
use std::ffi::OsStr;
use std::hash::{BuildHasher, Hasher};
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use microharness_convos::confined::{self, Dir};
use microprotocol_sandbox::config_tiers::{self, DefaultsCheck};

/// the comment line a renamed file ends with
pub const MARK: &str = "# tier names: large, medium (once small) and small (once tiny): fx-microharness renamed them in this file, once";

/// the state file that lists the config files already looked at, one path to a line
const STATE_FILE: &str = "tier-names-migrated";

/// what an old tier name is now: `small` is `medium`, `tiny` is `small`; the others are as they were
pub fn renamed(tier: &str) -> Option<&'static str> {
    match tier {
        "small" => Some("medium"),
        "tiny" => Some("small"),
        _ => None,
    }
}

/// a line for the start-up notices: a warning, or a note
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub warning: bool,
    pub text: String,
}

/// what `migrate_configs` has to say, until the start-up notices take it
static NOTES: Mutex<Vec<Notice>> = Mutex::new(Vec::new());

/// the notices of the migration, once: for the start-up warnings to emit
pub fn take_notes() -> Vec<Notice> {
    std::mem::take(&mut *NOTES.lock().expect("tier notes lock"))
}

/// the config files this launch reads that can hold `[inference]` and that a person writes: tier 1 (when it was edited), tier 2,
/// and the microspace's tiers 3 and 4 (an anonymous session reads no microspace tier). The macrospace's files are of another
/// format, which has no `[inference]`
fn files() -> Vec<PathBuf> {
    let mut files = vec![crate::config::global_config_file(), config_tiers::global_local_config_file()];
    if !crate::anonymous::active() {
        let dotdir = microprotocol_util::microspace_dotdir();
        files.push(dotdir.join("config.toml"));
        files.push(dotdir.join("config.local.toml"));
    }
    files
}

/// the one-time rename of the tier names in the config files, before the config loads: what it says is kept for
/// [`take_notes`]. Safe to run again: a file is looked at once (and a file it changed says so)
pub fn migrate_configs() {
    let notes = migrate_files(&files(), &crate::config::state_dir().join(STATE_FILE));
    NOTES.lock().expect("tier notes lock").extend(notes);
}

/// `migrate_configs` on the given files, with the given state file
pub fn migrate_files(files: &[PathBuf], state: &Path) -> Vec<Notice> {
    let seen = std::fs::read_to_string(state).unwrap_or_default();
    let mut said = Vec::new();
    let mut looked_at = String::new();
    for file in files {
        let key = file.to_string_lossy();
        if seen.lines().any(|l| l == key) {
            continue;
        }
        let (list, notice) = migrate_one(file, &temp_name);
        said.extend(notice);
        if list {
            looked_at.push_str(&format!("{key}\n"));
        }
    }
    if !looked_at.is_empty() {
        let _ = state.parent().map_or(Ok(()), std::fs::create_dir_all);
        let _ = std::fs::write(state, format!("{seen}{}{looked_at}", if seen.is_empty() || seen.ends_with('\n') { "" } else { "\n" }));
    }
    said
}

/// one file: whether it is now looked at for good (a file that could not be read or written, or is a link, is looked at again at
/// the next start), and what to say of it; `temp` names the new file the text is written to
fn migrate_one(file: &Path, temp: &dyn Fn(&OsStr) -> String) -> (bool, Option<Notice>) {
    let (Some(parent), Some(name)) = (file.parent(), file.file_name()) else { return (true, None) };
    // the folder is reached through the no-follow walk (a declared link is followed, as the config load follows it), so
    // the file is never reached through an undeclared link
    let dir: Dir = match confined::open(parent) {
        Ok(dir) => dir,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (true, None), // no folder: no file
        Err(_) => return (false, None),
    };
    let opened = dir.open_file(name);
    let mut open = match opened {
        Ok(open) => open,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (true, None),
        Err(e) => return match confined::link_refused(&e) {
            Some(link) => (false, Some(link_notice(file, &link.target))),
            None => (false, None),
        },
    };
    let mut text = String::new();
    let Ok(mode) = open.read_to_string(&mut text).and_then(|_| open.metadata()).map(|m| m.permissions().mode() & 0o777) else {
        return (false, None);
    };
    drop(open);
    if text.lines().any(|l| l.trim() == MARK) || matches!(config_tiers::check_defaults(&text), DefaultsCheck::Unedited { .. }) {
        return (true, None); // renamed already, or the shipped defaults (a release's own file, replaced on install)
    }
    let Ok(old) = text.parse::<toml::Table>() else { return (false, None) }; // broken: the load says so; looked at again once mended
    let (expected, changes) = rename_tree(&old);
    if changes.is_empty() {
        return (true, None);
    }
    let Some(new) = rename_text(&text).filter(|new| new.parse::<toml::Table>().is_ok_and(|t| t == expected)) else {
        return (true, Some(Notice { warning: true, text: format!(
            "{} holds old tier names that could not be renamed safely, so the file is left as it is (small is now medium and \
             tiny is now small; small means Haiku from here on): rename by hand {}", file.display(), changes.join(", ")) }));
    };
    let marked = format!("{new}{}\n{MARK}\n", if new.ends_with('\n') { "" } else { "\n" });
    match write_over(&dir, name, &marked, mode, &temp(name)) {
        Ok(()) => (true, Some(Notice { warning: false, text: format!(
            "tiers: small is now medium and tiny is now small in {}, so its settings run the same models as before", file.display()) })),
        Err(e) => match confined::link_refused(&e) {
            Some(link) => (false, Some(link_notice(file, &link.target))),
            None => (false, None), // not listed: the next start tries again
        },
    }
}

/// the warning for a config file that is a link: it is not followed, and not renamed
fn link_notice(file: &Path, target: &Path) -> Notice {
    Notice { warning: true, text: format!(
        "{} is a link to {}: not followed, so the old tier names in it are not renamed (small is now medium and tiny is now \
         small; small means Haiku from here on): rename them by hand in the file it leads to, or make it a file",
        file.display().to_string().escape_debug(), target.display().to_string().escape_debug()) }
}

/// a random name for the new file written beside `name`
fn temp_name(name: &OsStr) -> String {
    format!(".{}.{:016x}.tmp", name.to_string_lossy(), RandomState::new().build_hasher().finish())
}

/// `text` as a new file `temp` in `dir` (`O_EXCL | O_NOFOLLOW`, with `mode`), then renamed over `name`: a reader never sees half
/// a file, and a link at `temp` or at `name` is replaced or refused, never written through
fn write_over(dir: &Dir, name: &OsStr, text: &str, mode: u32, temp: &str) -> std::io::Result<()> {
    let temp = OsStr::new(temp);
    dir.write_new_with_mode(temp, text.as_bytes(), mode)?;
    dir.rename_into(temp, dir, name).inspect_err(|_| {
        let _ = dir.remove_entry(temp);
    })
}

/// `old` with the tier names renamed (`inference.tier` and the keys of each provider's `tiers` table), and where each was
fn rename_tree(old: &toml::Table) -> (toml::Table, Vec<String>) {
    use toml::Value;
    let mut table = old.clone();
    let mut changes = Vec::new();
    if let Some(Value::Table(inference)) = table.get_mut("inference") {
        if let Some(Value::String(tier)) = inference.get_mut("tier") {
            if let Some(new) = renamed(tier) {
                changes.push(format!("inference.tier = \"{tier}\" to \"{new}\""));
                *tier = new.to_string();
            }
        }
        if let Some(Value::Table(providers)) = inference.get_mut("providers") {
            for (provider, value) in providers.iter_mut() {
                let Value::Table(provider_table) = value else { continue };
                let Some(Value::Table(tiers)) = provider_table.get_mut("tiers") else { continue };
                let mut out = toml::Table::new();
                for (key, value) in std::mem::take(tiers) {
                    match renamed(&key) {
                        Some(new) => {
                            changes.push(format!("inference.providers.{provider}.tiers.{key} to {new}"));
                            out.insert(new.to_string(), value);
                        }
                        None => {
                            out.insert(key, value);
                        }
                    }
                }
                *tiers = out;
            }
        }
    }
    (table, changes)
}

/// `text` (a config file) with the old tier names renamed in `[inference] tier` and in the keys of a provider's `tiers`
/// table (a `[inference.providers.NAME.tiers]` table, a `tiers = { ... }` line or a `tiers.NAME = ...` line); None when
/// there is nothing to rename
pub fn rename_text(text: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut table = String::new();
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if trimmed.starts_with('[') {
            table = header_path(trimmed);
            out.push_str(line);
            continue;
        }
        let segments: Vec<&str> = table.split('.').collect();
        let new = match segments.as_slice() {
            ["inference"] => rename_tier_line(line),
            ["inference", "providers", _, "tiers"] => rename_key(line),
            ["inference", "providers", _] => rename_provider_line(line),
            _ => None,
        };
        out.push_str(new.as_deref().unwrap_or(line));
    }
    (out != text).then_some(out)
}

/// a table header's dotted path: `[ inference.providers.x.tiers ] # c` is `inference.providers.x.tiers`
fn header_path(header: &str) -> String {
    let inner = header.trim_start_matches('[');
    let inner = inner.split(']').next().unwrap_or(inner);
    inner.split('.').map(|s| s.trim().trim_matches(|c| c == '"' || c == '\'')).collect::<Vec<_>>().join(".")
}

/// an `[inference]` line `tier = "small"`, with the value renamed
fn rename_tier_line(line: &str) -> Option<String> {
    let indent = line.len() - line.trim_start().len();
    let rest = line[indent..].strip_prefix("tier")?;
    let after_key = rest.trim_start().strip_prefix('=')?;
    let value = after_key.trim_start();
    let quote = value.chars().next().filter(|c| *c == '"' || *c == '\'')?;
    let body = &value[1..];
    let end = body.find(quote)?;
    let new = renamed(&body[..end])?;
    let value_at = line.len() - value.len();
    Some(format!("{}{quote}{new}{}", &line[..value_at], &line[value_at + 1 + end..]))
}

/// a line of a provider's table: `tiers = { small = "x" }` or `tiers.small = "x"`
fn rename_provider_line(line: &str) -> Option<String> {
    let indent = line.len() - line.trim_start().len();
    let rest = line[indent..].strip_prefix("tiers")?;
    if let Some(dotted) = rest.strip_prefix('.') {
        return rename_key(dotted).map(|new| format!("{}tiers.{new}", &line[..indent]));
    }
    let after = rest.trim_start().strip_prefix('=')?;
    let table = after.trim_start();
    if !table.starts_with('{') {
        return None;
    }
    let at = line.len() - table.len();
    let new = rename_inline_table(table);
    (new != table).then(|| format!("{}{new}", &line[..at]))
}

/// a line that starts with a key (bare or quoted) and `=`, with the key renamed when it is an old tier name
fn rename_key(line: &str) -> Option<String> {
    let indent = line.len() - line.trim_start().len();
    let rest = &line[indent..];
    let (key, quoted, len) = match rest.chars().next()? {
        q @ ('"' | '\'') => {
            let end = rest[1..].find(q)?;
            (&rest[1..1 + end], Some(q), end + 2)
        }
        _ => {
            let len = rest.find(|c: char| !is_bare(c)).unwrap_or(rest.len());
            (&rest[..len], None, len)
        }
    };
    rest[len..].trim_start().starts_with('=').then_some(())?;
    let new = renamed(key)?;
    let new = quoted.map_or_else(|| new.to_string(), |q| format!("{q}{new}{q}"));
    Some(format!("{}{new}{}", &line[..indent], &rest[len..]))
}

/// whether `c` can be in a bare TOML key
fn is_bare(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-' || c == '_'
}

/// an inline table `{ small = "x", tiny = "y" }` (and what follows it on the line) with the keys renamed; the values,
/// the strings and a trailing comment are left as they are
fn rename_inline_table(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.char_indices().peekable();
    let mut expect_key = false;
    while let Some((i, c)) = chars.next() {
        match c {
            '#' => {
                out.push_str(&text[i..]);
                break;
            }
            '"' | '\'' => {
                let mut end = text.len();
                let mut escaped = false;
                for (j, d) in chars.by_ref() {
                    if c == '"' && !escaped && d == '\\' {
                        escaped = true;
                        continue;
                    }
                    if d == c && !escaped {
                        end = j + c.len_utf8();
                        break;
                    }
                    escaped = false;
                }
                let string = &text[i..end];
                match renamed(&string[1..string.len().saturating_sub(1)]).filter(|_| expect_key && string.len() >= 2) {
                    Some(new) => out.push_str(&format!("{c}{new}{c}")),
                    None => out.push_str(string),
                }
                expect_key = false;
            }
            '{' | ',' => {
                out.push(c);
                expect_key = true;
            }
            c if c.is_whitespace() => out.push(c),
            c if expect_key && is_bare(c) => {
                let mut end = i + c.len_utf8();
                while let Some(&(j, d)) = chars.peek() {
                    if !is_bare(d) {
                        break;
                    }
                    end = j + d.len_utf8();
                    chars.next();
                }
                out.push_str(renamed(&text[i..end]).unwrap_or(&text[i..end]));
                expect_key = false;
            }
            c => {
                out.push(c);
                expect_key = false;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests;
