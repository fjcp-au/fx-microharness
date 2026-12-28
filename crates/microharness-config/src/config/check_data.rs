//! `--check-data` for the config: every file the config reads, checked
//! against the current format without writing, locking or moving anything.
//! The files are `credentials.toml`, the tier files (the user's two, and the
//! microspace's two when a microspace is given) and the merged settings'
//! tables. Tier 1 absent is not a finding (the binary's copy stands in), and a
//! stale or edited tier 1 is a warning at startup, not a finding: neither is
//! an old format. See docs/fresh-install-design.md in fx-agents-arch.

use std::path::{Path, PathBuf};

use microprotocol_sandbox::config_tiers::{self, Tier};
use microprotocol_util::datacheck::DataFinding;

use super::tiers::{embedded_tier1, install_links, load_one};
use crate::config;

fn found(findings: &mut Vec<DataFinding>, path: &Path, error: config::Fatal) {
    let reason = error.to_string();
    // a located message ("... at FILE line N") belongs to that file
    let path = reason.lines().find_map(|l| l.trim().strip_prefix("at ")?.rsplit_once(" line ").map(|(p, _)| PathBuf::from(p))).unwrap_or_else(|| path.to_path_buf());
    findings.push(DataFinding::new(path, reason));
}

/// the walk of the tier files: mitp's check lists what the shared load
/// refuses; each other file is loaded with MICA's own table checks on top, and
/// a broken one is listed and left out (tier 1 gives way to the binary's
/// copy). `dotdir` is the microspace's `.microspace/`, or None for the user
/// level alone.
fn walk_tiers(dotdir: Option<&Path>, findings: &mut Vec<DataFinding>) -> (Vec<Tier>, bool) {
    // the suite's own links (the installer's) are declared before tier 1 is read: a misk install may link it
    install_links(&[]);
    let files = config::tier_files(dotdir);
    let refused = config_tiers::check_data(&files);
    let mut tiers = Vec::new();
    let mut whole = refused.is_empty();
    for file in &files {
        let tier1 = file.source == config_tiers::TIER_GLOBAL;
        if file.source != config_tiers::TIER_GLOBAL && file.source != config_tiers::TIER_GLOBAL_LOCAL {
            // the user's own links are declared before a file that may be one is read, as `tiers::load` does
            install_links(&tiers);
        }
        let own: Vec<&DataFinding> = refused.iter().filter(|f| f.path == file.path).collect();
        if !own.is_empty() {
            findings.extend(own.into_iter().cloned());
            if tier1 {
                tiers.push(embedded_tier1(&file.path));
            }
            continue;
        }
        if tier1 && !file.path.exists() {
            tiers.push(embedded_tier1(&file.path));
            continue;
        }
        match load_one(file) {
            Ok(tier) => tiers.push(tier),
            Err(e) => {
                whole = false;
                found(findings, &file.path, e);
                if tier1 {
                    tiers.push(embedded_tier1(&file.path));
                }
            }
        }
    }
    (tiers, whole)
}

/// every finding in the config files: the credentials, the tiers, and (when
/// every tier reads) the merged settings' tables. Read-only: nothing is bound,
/// frozen or written.
pub fn check(dotdir: Option<&Path>) -> Vec<DataFinding> {
    let mut findings = Vec::new();
    if let Err(e) = config::load_toml(&config::credentials_file()) {
        found(&mut findings, &config::credentials_file(), e);
    }
    let (tiers, whole) = walk_tiers(dotdir, &mut findings);
    if !whole {
        return findings;
    }
    let settings = config_tiers::merge_settings(&tiers);
    let files = config::tiers::files_most_specific_first(&tiers);
    let files: Vec<&Path> = files.iter().map(PathBuf::as_path).collect();
    let anonymous_dir = dotdir.map(Path::to_path_buf).unwrap_or_default();
    let merged = [
        config::inference::parse(&settings).map(|_| ()),
        config::conversation::load(&settings).map(|_| ()),
        config::toolbox::load(&settings, &tiers, &anonymous_dir, dotdir.is_none()).map(|_| ()),
    ];
    for result in merged {
        if let Err(e) = result {
            let message = config::diagnose::annotate(&e.to_string(), &files);
            found(&mut findings, files.first().copied().unwrap_or(Path::new("")), config::Fatal::Message(message));
        }
    }
    findings
}

#[cfg(test)]
mod tests;
