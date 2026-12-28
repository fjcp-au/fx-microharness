//! `fx-microharness --set-default-provider NAME [--macrospace DIR]` and `--unset-default-provider [--macrospace DIR]`:
//! the switch that moves every agent that follows the config to another provider (docs/model-tiers.md);
//! `/default-provider` is gone, refused with a pointer here.
//!
//! It rewrites one key, `[inference] provider`, at one level (150511): the user's `$(user-config)/microspace.local.toml`,
//! which every microspace's chain reads, or with `--macrospace DIR` the macrospace's own
//! `DIR/.macrospace/microspace.local.toml`, which wins over it. The file's comments and order are kept; each running
//! agent notices the file's new modified time as its next turn begins and moves (`inference::refresh`). It needs no
//! microspace: it runs from any folder. The report names the agents and the
//! microspaces that won't follow: an agent that pins a provider, a microspace whose own config sets a provider, one
//! whose `allowed-providers` leaves the provider out.

use std::path::{Path, PathBuf};

use microharness_config::config::{self, inference, Fallible, Fatal};
use microprotocol_sandbox::config_tiers;
use microprotocol_util::locations;
use microharness_convos::meta::Meta;
use microharness_convos::store::Store;
use serde_json::{Map, Value};

pub const USAGE: &str = "usage: fx-microharness --set-default-provider NAME [--macrospace DIR]\n       fx-microharness --unset-default-provider [--macrospace DIR]";

/// the longest list of names a report gives under one heading
const LISTED: usize = 12;

/// how deep below a macrospace's root the report looks for microspaces
const DEPTH: usize = 4;

/// the key both commands write: named once, so a rename is one line
const KEY: &str = "provider";

/// whose default a command sets: the user's (the global one), or one macrospace's
#[derive(Debug, Clone, PartialEq)]
pub enum Level {
    User,
    Macrospace { root: PathBuf, name: String },
}

impl Level {
    /// the level of `--macrospace DIR`: DIR holds a `.macrospace/` folder and is not the scratch macrospace, which has
    /// no level of its own
    pub fn macrospace(dir: &str) -> Result<Level, String> {
        let root = locations::realpath(&locations::absolute(Path::new(dir)));
        if !root.join(".macrospace").is_dir() {
            return Err(format!("{} holds no .macrospace/ folder: --macrospace takes a macrospace's root", root.display()));
        }
        if locations::macrospace_level_dir_in(&root, &locations::state_dir()).is_none() {
            return Err(format!("{} is the scratch macrospace, which has no default provider of its own", root.display()));
        }
        let name = root.file_name().map_or_else(|| root.display().to_string(), |n| n.to_string_lossy().into_owned());
        Ok(Level::Macrospace { root, name })
    }

    /// the file the commands write
    pub fn file(&self) -> PathBuf {
        match self {
            Level::User => config_tiers::global_local_config_file(),
            Level::Macrospace { root, .. } => root.join(".macrospace").join("microspace.local.toml"),
        }
    }

    /// the level's broader, tracked file
    fn tracked(&self) -> PathBuf {
        match self {
            // last known good reads its own shipped file
            Level::User => config::global_config_file(),
            Level::Macrospace { root, .. } => root.join(".macrospace").join("microspace.toml"),
        }
    }

    /// what the report's first line calls the default
    fn label(&self) -> String {
        match self {
            Level::User => "global default provider".to_string(),
            Level::Macrospace { name, .. } => format!("default provider of macrospace {name}"),
        }
    }

    /// whose default an agent follows
    fn follows(&self) -> String {
        match self {
            Level::User => "the global default".to_string(),
            Level::Macrospace { name, .. } => format!("macrospace {name}'s default"),
        }
    }

    /// where the report looks for microspaces
    fn scan(&self) -> PathBuf {
        match self {
            Level::User => here(),
            Level::Macrospace { root, .. } => root.clone(),
        }
    }
}

/// where the command runs: the launch directory, which is a microspace when it has a `.microspace/`
pub fn here() -> PathBuf {
    std::env::current_dir().unwrap_or_default()
}

/// the arguments: the provider (for set) and the level
fn parse(args: &[String], with_name: bool) -> Fallible<(Option<String>, Level)> {
    let usage = || Fatal::Message(USAGE.into());
    let (mut name, mut level) = (None, None);
    let mut words = args.iter();
    while let Some(word) = words.next() {
        if word == "--macrospace" {
            let dir = words.next().filter(|d| !d.starts_with("--")).ok_or_else(usage)?;
            if level.replace(Level::macrospace(dir).map_err(|why| Fatal::Message(format!("error: {why}")))?).is_some() {
                return Err(usage());
            }
        } else if with_name && name.is_none() && !word.starts_with("--") {
            name = Some(word.clone());
        } else {
            return Err(usage());
        }
    }
    if with_name && name.is_none() {
        return Err(usage());
    }
    Ok((name, level.unwrap_or(Level::User)))
}

/// `--set-default-provider NAME` or `--unset-default-provider`, at a level: change it, say who won't follow. No
/// microspace is needed: a plain folder is opened as an anonymous session, which reads the user's tiers
pub fn main(unset: bool, args: &[String]) -> Fallible<i32> {
    let (name, level) = parse(args, !unset)?;
    microharness_config::anonymous::allow(true);
    config::load()?;
    let table = table_of(&level);
    let done = match name {
        Some(name) => set(&table, &name, &level.scan(), &level),
        None => unset_level(&level.scan(), &level),
    };
    match done {
        Ok(lines) => {
            lines.iter().for_each(|line| println!("{line}"));
            Ok(0)
        }
        Err(why) => Err(Fatal::Message(format!("error: {why}"))),
    }
}

/// the [inference] table the level's provider is chosen from: the loaded chain's, and for a macrospace its own files'
/// providers and `allowed-providers` too (a folder with no microspace loads the user's tiers alone)
fn table_of(level: &Level) -> Map<String, Value> {
    let mut table = inference::live_table();
    if let Level::Macrospace { root, .. } = level {
        for file in ["microspace.toml", "microspace.local.toml"] {
            let Ok(tier) = config::load_toml(&root.join(".macrospace").join(file)) else { continue };
            let Some(own) = tier.get("inference").and_then(Value::as_object) else { continue };
            if let Some(providers) = own.get("providers").and_then(Value::as_object) {
                let mine = table.entry("providers").or_insert_with(|| Value::Object(Map::new()));
                if let Some(mine) = mine.as_object_mut() {
                    mine.extend(providers.clone());
                }
            }
            if let Some(allowed) = own.get("allowed-providers") {
                table.insert("allowed-providers".into(), allowed.clone());
            }
        }
    }
    table
}

/// the provider `file` itself sets under `[inference]`
fn own_value(file: &Path) -> Option<String> {
    let tier = config::load_toml(file).ok()?;
    tier.get("inference")?.get(KEY)?.as_str().filter(|p| !p.is_empty()).map(String::from)
}

/// the providers of an [inference] table: the real ones and the shorthands, each sorted
fn names_in(table: &Map<String, Value>) -> (Vec<String>, Vec<String>) {
    let (mut real, mut shorthands) = (Vec::new(), Vec::new());
    for (name, t) in table.get("providers").and_then(Value::as_object).into_iter().flatten() {
        if t.as_object().is_some_and(|t| t.contains_key("provider")) { shorthands.push(name.clone()) } else { real.push(name.clone()) }
    }
    (real, shorthands)
}

/// set `[inference] provider` to the provider `arg` names (a full name or a unique fragment, among the chain's `table`),
/// and report; the text says why when it can't
pub fn set(table: &Map<String, Value>, arg: &str, here: &Path, level: &Level) -> Result<Vec<String>, String> {
    let (real, shorthands) = names_in(table);
    let all: Vec<String> = real.iter().chain(shorthands.iter()).cloned().collect();
    let Some(name) = inference::resolve_provider_name_in(&all, arg) else {
        return Err(format!("no provider matches '{arg}' (unknown or ambiguous) --- providers: {}", real.join(", ")));
    };
    if shorthands.contains(&name) {
        return Err(format!("'{name}' is a shorthand, a provider with one model: as the default it would put every agent that follows a tier on that \
                            one model --- name the provider instead ({})", real.join(", ")));
    }
    if let Some(allowed) = table.get("allowed-providers").and_then(Value::as_array) {
        if !allowed.iter().filter_map(Value::as_str).any(|a| a == name) {
            return Err(format!("'{name}' is not in [inference] allowed-providers"));
        }
    }
    let file = level.file();
    let old = std::fs::read_to_string(&file).unwrap_or_default();
    let new = with_provider(&old, &name);
    let was = own_value(&file).unwrap_or_else(|| "none".to_string());
    check_text(&new, &name, &file)?;
    if new != old {
        write_atomically(&file, &new).map_err(|e| format!("cannot write {}: {e}", file.display()))?;
    }
    let mut lines = vec![format!("{}: {name} (was {was}), set in {}", level.label(), file.display()),
                          format!("every agent that follows {} moves to it as its next turn begins", level.follows())];
    lines.extend(wont_follow(here, &name, &shorthands_of(table, &name), level));
    Ok(lines)
}

/// remove the level's own `[inference] provider`, so its agents follow the broader level, and report what applies now
pub fn unset_level(here: &Path, level: &Level) -> Result<Vec<String>, String> {
    let file = level.file();
    let old = std::fs::read_to_string(&file).unwrap_or_default();
    let Some(was) = own_value(&file) else {
        let mut lines = vec![format!("{}: not set in {}, so there is nothing to unset", level.label(), file.display())];
        lines.extend(applies(level).0);
        return Ok(lines);
    };
    let new = without_provider(&old).ok_or_else(|| format!("{} is laid out in a way this edit can't follow safely: remove `provider` under [inference] there by hand", file.display()))?;
    let parsed: Result<toml::Table, _> = new.parse();
    if parsed.as_ref().map_or(true, |t| t.get("inference").and_then(|i| i.get(KEY)).is_some()) {
        return Err(format!("{} is laid out in a way this edit can't follow safely: remove `provider` under [inference] there by hand", file.display()));
    }
    write_atomically(&file, &new).map_err(|e| format!("cannot write {}: {e}", file.display()))?;
    let mut lines = vec![format!("{}: unset in {} (was {was})", level.label(), file.display())];
    let (said, now) = applies(level);
    lines.extend(said);
    if let Some(now) = now {
        lines.push(format!("every agent that follows {} moves to {now} as its next turn begins", level.follows()));
        lines.extend(wont_follow(here, &now, &[], level));
    }
    Ok(lines)
}

/// what applies at the level now, in words (and which provider), and where a file of the level itself still sets it
fn applies(level: &Level) -> (Vec<String>, Option<String>) {
    let mut files = vec![level.file(), level.tracked()];
    if matches!(level, Level::Macrospace { .. }) {
        files.extend([Level::User.file(), Level::User.tracked()]);
    }
    let Some((file, provider)) = files.into_iter().find_map(|f| own_value(&f).map(|p| (f, p))) else {
        return (vec!["no file sets a default provider: the shipped default applies".to_string()], None);
    };
    let mut said = vec![format!("the default provider now is {provider}, from {}", file.display())];
    if matches!(level, Level::Macrospace { .. }) && file == level.tracked() {
        said.push(format!("{} still sets it: only a hand edit of that file clears it", file.display()));
    }
    (said, Some(provider))
}

/// `text` without its `[inference] provider` line; none when it has none
pub fn without_provider(text: &str) -> Option<String> {
    let mut out = String::new();
    let (mut in_inference, mut removed) = (false, false);
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_inference = trimmed.trim_start_matches('[').split(']').next().is_some_and(|t| t.trim() == "inference") && !trimmed.starts_with("[[");
        } else if in_inference && !removed && trimmed.contains('=') && trimmed.split('=').next().is_some_and(|k| k.trim() == KEY) {
            removed = true;
            continue;
        }
        out.push_str(line);
    }
    removed.then_some(out)
}

/// the shorthands whose provider is `name`: a list that names one allows the provider's pair
fn shorthands_of(table: &Map<String, Value>, name: &str) -> Vec<String> {
    table.get("providers").and_then(Value::as_object).into_iter().flatten()
        .filter(|(_, t)| t.get("provider").and_then(Value::as_str) == Some(name)).map(|(n, _)| n.clone()).collect()
}

/// the edit parses as TOML and says what was asked
fn check_text(text: &str, name: &str, file: &Path) -> Result<(), String> {
    let parsed: Result<toml::Table, _> = text.parse();
    match parsed {
        Ok(t) if t.get("inference").and_then(|i| i.get("provider")).and_then(|p| p.as_str()) == Some(name) => Ok(()),
        _ => Err(format!("{} is laid out in a way this edit can't follow safely: set `provider = \"{name}\"` under [inference] there by hand",
                         file.display())),
    }
}

/// a temporary file beside it, then a rename: a reader never sees half a file
fn write_atomically(file: &Path, text: &str) -> std::io::Result<()> {
    // a symlinked file is written through, not replaced by a plain one
    let file = &std::fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf());
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let temp = file.with_extension("toml.tmp");
    std::fs::write(&temp, text)?;
    std::fs::rename(&temp, file)
}

/// `text` (a tier file, or nothing) with `[inference] provider` set to `name`: the key's line is replaced where it is
/// (its comment kept), else added under `[inference]`, else a table is added; a new file gets the header every tier
/// file starts with
pub fn with_provider(text: &str, name: &str) -> String {
    let value = Value::String(name.to_string()).to_string();
    if text.trim().is_empty() {
        return format!("format  = \"{}\"\nversion = {}\n\n[inference]\nprovider = {value}\n", config_tiers::MICROSPACE_FORMAT, config_tiers::CONFIG_VERSION);
    }
    let mut out = String::new();
    let mut in_inference = false;
    let mut header_end = None;
    let mut done = false;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_inference = trimmed.trim_start_matches('[').split(']').next().is_some_and(|t| t.trim() == "inference") && !trimmed.starts_with("[[");
        } else if in_inference && !done && trimmed.split('=').next().is_some_and(|k| k.trim() == "provider") && trimmed.contains('=') {
            let indent = &line[..line.len() - line.trim_start().len()];
            out.push_str(&format!("{indent}provider = {value}{}\n", comment_of(line)));
            done = true;
            continue;
        }
        out.push_str(line);
        if in_inference && trimmed.starts_with('[') && header_end.is_none() {
            if !out.ends_with('\n') {
                out.push('\n');
            }
            header_end = Some(out.len());
        }
    }
    if done {
        return out;
    }
    match header_end {
        Some(at) => {
            out.insert_str(at, &format!("provider = {value}\n"));
            out
        }
        None => {
            if !out.ends_with('\n') {
                out.push('\n');
            }
            format!("{out}\n[inference]\nprovider = {value}\n")
        }
    }
}

/// the comment that follows a `key = "value"` line's string, with its leading space (empty when there is none)
fn comment_of(line: &str) -> String {
    let Some((_, after)) = line.split_once('=') else { return String::new() };
    let rest = match after.trim_start().strip_prefix('"') {
        Some(body) => body.split_once('"').map_or("", |(_, rest)| rest),
        None => return String::new(),
    };
    let rest = rest.trim();
    if rest.starts_with('#') { format!("  {rest}") } else { String::new() }
}

/// what the report says won't follow: agents pinned to a provider and microspaces whose config sets their own, in the
/// microspace this runs in and the others of its macrospace
fn wont_follow(here: &Path, name: &str, shorthands: &[String], level: &Level) -> Vec<String> {
    let mut macros = Vec::new();
    if *level == Level::User {
        let macrospace = Some(here.to_path_buf()).filter(|h| h.join(".macrospace").is_dir())
            .or_else(|| locations::find_macrospace(here));
        if let Some(top) = macrospace {
            let own = Level::Macrospace { root: top.clone(), name: String::new() };
            if let Some((file, provider)) = [own.file(), own.tracked()].into_iter().find_map(|f| own_value(&f).map(|p| (f, p))) {
                if provider != name {
                    let label = top.file_name().map_or_else(|| top.display().to_string(), |n| n.to_string_lossy().into_owned());
                    macros.push(format!("{label} ({provider}, set in {})", file.display()));
                }
            }
        }
    }
    let mut pinned = Vec::new();
    let mut own = Vec::new();
    let mut excluded = Vec::new();
    let mut unmapped = Vec::new();
    let mut switched = Vec::new();
    for root in microspaces(here) {
        let label = root.file_name().map_or_else(|| root.display().to_string(), |n| n.to_string_lossy().into_owned());
        let dotdir = root.join(".microspace");
        let own_setting = own_inference(&dotdir);
        let agents = agent_metas(&root);
        // a microspace whose own config names another provider doesn't follow, so its agents' tiers don't matter here
        let follows = own_setting.0.as_deref().is_none_or(|p| p == name)
            && own_setting.1.as_ref().is_none_or(|allowed| allowed.iter().any(|a| a == name || shorthands.contains(a)));
        if follows {
            for (agent, tier) in tiers_in(&agents) {
                if inference::tier_model(name, &tier).is_none() {
                    unmapped.push(format!("{label}: {agent} (tier {tier})"));
                }
            }
        }
        for (agent, provider) in emergency_in(&agents) {
            switched.push(format!("{label}: {agent} ({provider})"));
        }
        for (agent, provider) in pins_in(&agents) {
            if provider != name {
                pinned.push(format!("{label}: {agent} ({provider})"));
            }
        }
        match own_setting {
            (Some(provider), _) if provider != name => own.push(format!("{label} ({provider})")),
            (_, Some(allowed)) if !allowed.iter().any(|a| a == name || shorthands.contains(a)) => excluded.push(label),
            _ => {}
        }
    }
    let mut lines = Vec::new();
    let sections = [
        ("these will not follow:", "agents pinned to a provider (/provider NAME pins one; /provider default lets it follow)", pinned),
        ("these will not follow:", "agents switched to the emergency provider (/emergency-off ends it; they then follow)", switched),
        ("these will not follow:", "macrospaces whose own default provider is set (their own `.macrospace/` files)", macros),
        ("these will not follow:", "microspaces whose own config sets [inference] provider", own),
        ("these will not follow:", &*format!("microspaces whose [inference] allowed-providers leaves {name} out"), excluded),
        ("these will follow, on a tier the provider maps no model for:",
         &*format!("agents that will run {name}'s default model, not the model of their tier (/tier NAME picks another)"), unmapped),
    ];
    let mut led = "";
    for (lead, heading, names) in sections {
        if names.is_empty() {
            continue;
        }
        if led != lead {
            lines.push(lead.to_string());
            led = lead;
        }
        lines.push(format!("  {heading}:"));
        lines.extend(names.iter().take(LISTED).map(|n| format!("    {n}")));
        if names.len() > LISTED {
            lines.push(format!("    ... and {} more", names.len() - LISTED));
        }
    }
    if let Some(tier) = inference::default_tier().filter(|t| inference::tier_model(name, t).is_none()) {
        lines.push(format!("the config's tier '{tier}' maps no model on {name}: the agents that follow the config run its default model"));
    }
    lines
}

/// the microspace `here` is, or is in, and every microspace below its macrospace's root
pub(crate) fn microspaces(here: &Path) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if here.join(".microspace").is_dir() {
        roots.push(here.to_path_buf());
    }
    let macrospace = Some(here.to_path_buf()).filter(|h| h.join(".macrospace").is_dir())
        .or_else(|| microprotocol_util::locations::find_macrospace(here));
    if let Some(top) = macrospace {
        find_microspaces(&top, DEPTH, &mut roots);
    }
    roots.sort();
    roots.dedup();
    roots
}

fn find_microspaces(dir: &Path, depth: usize, found: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if !path.is_dir() || name.starts_with('.') || ["target", "node_modules", "tmp", "z_archive"].contains(&name.as_str()) {
            continue;
        }
        if path.join(".microspace").is_dir() {
            found.push(path);
        } else if depth > 1 {
            find_microspaces(&path, depth - 1, found);
        }
    }
}

/// the agents of the microspace at `root`, old store and packages alike, each with its name and meta.json (the package's
/// own name for one in a `*.agent` package, where meta.json sits in its `conversation/` folder), by name
fn agent_metas(root: &Path) -> Vec<(String, Meta)> {
    let mut agents: Vec<(String, Meta)> = Store::for_microspace(root).paths().into_iter().map(|path| {
        let own = if path.file_name().is_some_and(|n| n == "conversation") { path.parent() } else { Some(path.as_path()) };
        let name = own.and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        (name, Meta::read(&path))
    }).collect();
    agents.sort_by(|a, b| a.0.cmp(&b.0));
    agents
}

/// the agents that follow the config on a tier (a tier pin, no provider or model pin), each with the tier
fn tiers_in(agents: &[(String, Meta)]) -> Vec<(String, String)> {
    agents.iter().filter_map(|(name, meta)| {
        let tier = meta.tier.clone().filter(|_| meta.provider.is_none() && meta.model.is_none())?;
        Some((name.clone(), tier))
    }).collect()
}

/// the agents that the emergency provider has switched, each with that provider
fn emergency_in(agents: &[(String, Meta)]) -> Vec<(String, String)> {
    agents.iter().filter_map(|(name, meta)| Some((name.clone(), meta.emergency()?.provider))).collect()
}

/// the agents that pin a provider, each with the pin
fn pins_in(agents: &[(String, Meta)]) -> Vec<(String, String)> {
    agents.iter().filter_map(|(name, meta)| Some((name.clone(), meta.provider.clone()?))).collect()
}

/// a microspace's own `[inference]`: the provider and the allowed-providers list its two config files set, the more
/// specific one first (a file that doesn't read is no setting)
fn own_inference(dotdir: &Path) -> (Option<String>, Option<Vec<String>>) {
    let (mut provider, mut allowed) = (None, None);
    for file in ["config.local.toml", "config.toml"] {
        let Ok(table) = config::load_toml(&dotdir.join(file)) else { continue };
        let Some(inference) = table.get("inference").and_then(Value::as_object) else { continue };
        provider = provider.or_else(|| inference.get("provider").and_then(Value::as_str).filter(|p| !p.is_empty()).map(String::from));
        allowed = allowed.or_else(|| inference.get("allowed-providers").and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect()));
    }
    (provider, allowed)
}

#[cfg(test)]
mod tests;
