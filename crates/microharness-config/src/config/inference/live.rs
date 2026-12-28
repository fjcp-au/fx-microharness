//! The [inference] state as the config files stand now. The configuration is
//! frozen at startup (`config::cfg()`), but one switch has to reach agents that
//! are already running: `[inference] provider` and the tiers in the user's
//! `microspace.local.toml` (docs/model-tiers.md). So the tier files' modified
//! times are noted at each load, and `refresh` --- called as a turn begins ---
//! re-reads them when one moved, replacing what the `inference` accessors read.
//! A change that doesn't load is reported once and ignored: the session keeps
//! what it had.

use std::path::PathBuf;
use std::sync::{Mutex, RwLock};
use std::time::SystemTime;

use microprotocol_sandbox::config_tiers;

use super::Inference;
use crate::config;

/// the [inference] a `refresh` loaded; None until one differs from the frozen one
static LIVE: RwLock<Option<&'static Inference>> = RwLock::new(None);

/// each tier file with its modified time and length (None: no such file)
type Signature = Vec<(PathBuf, Option<(SystemTime, u64)>)>;

/// the files as they stood at the last load or refresh
static SEEN: Mutex<Option<Signature>> = Mutex::new(None);

/// the [inference] state that stands: the last refresh's, else the frozen one's
pub(super) fn live() -> &'static Inference {
    LIVE.read().expect("live lock").unwrap_or(&config::cfg().inference)
}

fn signature() -> Signature {
    let dotdir = (!crate::anonymous::active()).then(|| config::cfg().microspace_dotdir.clone());
    config::tier_files(dotdir.as_deref()).into_iter().map(|file| {
        let stamp = std::fs::metadata(&file.path).ok().and_then(|m| Some((m.modified().ok()?, m.len())));
        (file.path, stamp)
    }).collect()
}

/// a configuration was just built: what it read is what stands, and the files
/// are noted as they are now
pub fn note_loaded() {
    *LIVE.write().expect("live lock") = None;
    *SEEN.lock().expect("seen lock") = Some(signature());
}

/// what `refresh` found
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refresh {
    /// no config file moved, or none that changed [inference]
    Unchanged,
    /// [inference] changed and now stands
    Changed,
    /// a config file moved and doesn't load: the session keeps what it had (the message names the file)
    Failed(String),
}

/// re-read the config files when one has moved since the last look, and let
/// [inference] stand as they say now
pub fn refresh() -> Refresh {
    if !config::is_loaded() {
        return Refresh::Unchanged;
    }
    let now = signature();
    {
        let mut seen = SEEN.lock().expect("seen lock");
        if seen.as_ref() == Some(&now) {
            return Refresh::Unchanged;
        }
        *seen = Some(now); // a file that doesn't load is reported once, not at every turn
    }
    let dotdir = (!crate::anonymous::active()).then(|| config::cfg().microspace_dotdir.clone());
    let mut problems = Vec::new();
    let tiers = match config::tiers::load(dotdir.as_deref(), &mut problems) {
        Ok((tiers, _)) => tiers,
        Err(e) => return Refresh::Failed(e.to_string()),
    };
    let fresh = match super::parse(&config_tiers::merge_settings(&tiers)) {
        Ok(fresh) => fresh,
        Err(e) => return Refresh::Failed(e.to_string()),
    };
    let held = live();
    if fresh.table == held.table && fresh.allowed == held.allowed {
        return Refresh::Unchanged;
    }
    *LIVE.write().expect("live lock") = Some(Box::leak(Box::new(fresh)));
    Refresh::Changed
}
