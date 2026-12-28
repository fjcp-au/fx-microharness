//! `fx-microharness --save-emergency`: keep a known-good copy of this install, to run when Max
//! (FXMacroscope) or the normal installs won't start.
//!
//! The copy lives in `$(user-state)/emergency/`, where no install or upgrade reaches:
//! - `bin/`: `fx-microharness`, `fx-microtoolbox`, `fx-microproxy` and `fx-microscope`, copied from
//!   the directory this binary runs from (the harness finds its siblings beside itself)
//! - `config/fx-agents/`: a config root of its own --- the shipped defaults and `SYSTEM-PROMPT.md` as
//!   this release ships them, a `microspace.local.toml` choosing one Anthropic API provider, and
//!   that provider's API key copied from the live credentials (mode 600)
//! - `state/` and `cache/`: empty, for the copy's own use
//!
//! The previous copy stays as `emergency.prev/`. The launcher, `~/.local/bin/mics-emergency`, is a
//! short shell script that points the three XDG bases at the copy and starts `fx-microscope
//! --anonymous` (the terminal UI, which launches the core beside itself) in the current folder.
//! Nothing in the copy reads the shared protocol checkout, the installed programs or the live config.

use std::fs;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use microharness_config::config::{Fallible, Fatal};

/// the programs the copy holds: the harness, and what it and its terminal UI need beside it
pub const BINARIES: [&str; 4] = ["fx-microharness", "fx-microtoolbox", "fx-microproxy", "fx-microscope"];

/// the provider the copy runs on (a shorthand of Anthropic's provider and Opus); its table is in the
/// shipped defaults, its key in the credentials, under its own name or under its provider's
pub const PROVIDER: &str = "anthropic-opus";

/// the provider table behind `PROVIDER`: the live credentials may hold the key there instead
const KEY_PROVIDER: &str = "anthropic";

/// the launcher's file name, in `~/.local/bin/`
pub const LAUNCHER: &str = "mics-emergency";

/// the launcher's second line: what marks a file as ours
const MARKER: &str = "# written by fx-microharness --save-emergency";

/// where everything is: the live side to copy from, the places to write to
pub struct Paths {
    /// the directory the running harness lives in: the binaries are copied from here
    pub bin_dir: PathBuf,
    /// the live `$(user-config)/`: where the credentials are
    pub config_dir: PathBuf,
    /// the live `$(user-state)/`: `emergency/` and `emergency.prev/` go under it
    pub state_dir: PathBuf,
    /// the folder the launcher is written to
    pub launcher_dir: PathBuf,
}

impl Paths {
    /// this process's: beside the running binary (symlinks followed), the XDG folders, `~/.local/bin/`
    pub fn live() -> Fallible<Paths> {
        let me = std::env::current_exe().map_err(|e| Fatal::Message(format!("cannot find the running program: {e}")))?;
        let me = fs::canonicalize(&me).unwrap_or(me);
        let bin_dir = me.parent().map(Path::to_path_buf).ok_or_else(|| Fatal::Message("the running program has no folder".into()))?;
        let home = std::env::var_os("HOME").map(PathBuf::from).filter(|h| h.is_absolute())
            .ok_or_else(|| Fatal::Message("HOME is not set".into()))?;
        Ok(Paths { bin_dir, config_dir: microprotocol_util::config_dir(), state_dir: microprotocol_util::state_dir(),
                   launcher_dir: home.join(".local/bin") })
    }

    pub fn current(&self) -> PathBuf { self.state_dir.join("emergency") }
    pub fn previous(&self) -> PathBuf { self.state_dir.join("emergency.prev") }
    fn building(&self) -> PathBuf { self.state_dir.join("emergency.new") }
}

/// the user config the copy runs on: tier 2, one provider picked
fn local_config() -> String {
    format!("format  = \"fx-microspace-config\"\nversion = 2\n\n\
             # the emergency copy's own settings: one Anthropic API provider, set by fx-microharness --save-emergency\n\
             [inference]\nprovider = \"{PROVIDER}\"\n")
}

/// the credentials file the copy gets: the provider's key, nothing else
fn credentials_for(live: &Path) -> Fallible<String> {
    let text = fs::read_to_string(live).map_err(|e| Fatal::Message(format!(
        "error: cannot read the live credentials {}: {e}", live.display())))?;
    let parsed: toml::Table = text.parse().map_err(|_| Fatal::Message(format!(
        "error: the live credentials {} are not valid TOML", live.display())))?;
    let section = |name: &str| parsed.get("inference").and_then(|v| v.get("providers")).and_then(|v| v.get(name))
        .and_then(|v| v.get("api-key")).and_then(|v| v.as_str()).filter(|k| !k.is_empty());
    let key = section(PROVIDER).or_else(|| section(KEY_PROVIDER))
        .ok_or_else(|| Fatal::Message(format!(
            "error: no API key for {PROVIDER} in {}: add [inference.providers.{PROVIDER}] api-key = \"...\" first", live.display())))?;
    let mut entry = toml::Table::new();
    entry.insert("api-key".into(), toml::Value::String(key.to_string()));
    let mut providers = toml::Table::new();
    providers.insert(PROVIDER.into(), toml::Value::Table(entry));
    let mut inference = toml::Table::new();
    inference.insert("providers".into(), toml::Value::Table(providers));
    let mut root = toml::Table::new();
    root.insert("inference".into(), toml::Value::Table(inference));
    toml::to_string(&root).map_err(|e| Fatal::Message(format!("error: cannot write the credentials: {e}")))
}

/// a file made private from the start: mode 600
fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    let mut file = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?;
    file.write_all(text.as_bytes())
}

fn io(what: &str, e: std::io::Error) -> Fatal {
    Fatal::Message(format!("error: {what}: {e}"))
}

/// `.ctx("what failed")?` on an I/O result: the error says what was being done
trait Ctx<T> {
    fn ctx(self, what: &str) -> Fallible<T>;
}

impl<T> Ctx<T> for std::io::Result<T> {
    fn ctx(self, what: &str) -> Fallible<T> { self.map_err(|e| io(what, e)) }
}

/// the launcher script for a state folder: the XDG bases pointed at the copy, then the terminal UI
fn launcher_script(state_dir: &Path) -> String {
    let state = state_dir.display();
    format!(r#"#!/bin/sh
{MARKER}: runs the saved known-good MICS, apart from every install and config
#   mics-emergency            start it in the current folder (anonymous: nothing is written there)
#   mics-emergency --prev     the copy before the last save
#   mics-emergency --check    print each program's version and load the config, without calling a model
# anything else goes to fx-microscope (a conversation name, ...)
root='{state}/emergency'
check=
while [ $# -gt 0 ]; do
    case "$1" in
        --prev) root='{state}/emergency.prev'; shift ;;
        --check) check=1; shift ;;
        *) break ;;
    esac
done
if [ ! -x "$root/bin/fx-microscope" ]; then
    echo "mics-emergency: no saved copy in $root (save one with: fx-microharness --save-emergency)" >&2
    exit 1
fi
export XDG_CONFIG_HOME="$root/config" XDG_STATE_HOME="$root/state" XDG_CACHE_HOME="$root/cache"
if [ -n "$check" ]; then
    for program in {programs}; do
        printf '%s: ' "$program"
        "$root/bin/$program" --version || exit 1
    done
    cd "$root" || exit 1
    "$root/bin/fx-microharness" --anonymous --check || exit 1
    echo "mics-emergency: $root is fine"
    exit 0
fi
exec "$root/bin/fx-microscope" --anonymous "$@"
"#, programs = BINARIES.join(" "))
}

/// make the copy; the lines to say. `defaults` and `prompt` are the shipped files as this release has them
pub fn save(paths: &Paths, defaults: &str, prompt: &str) -> Fallible<Vec<String>> {
    for name in BINARIES {
        let from = paths.bin_dir.join(name);
        if !from.is_file() {
            return Err(Fatal::Message(format!("error: {} is not beside this program: nothing saved", from.display())));
        }
    }
    let credentials = credentials_for(&paths.config_dir.join("secrets/credentials.toml"))?;
    let building = paths.building();
    let _ = fs::remove_dir_all(&building);
    let config = building.join("config").join(microprotocol_util::APP_DIR);
    for dir in [building.join("bin"), config.join("secrets"), building.join("state"), building.join("cache")] {
        fs::create_dir_all(&dir).ctx(&format!("cannot make {}", dir.display()))?;
    }
    let mut lines = Vec::new();
    for name in BINARIES {
        let to = building.join("bin").join(name);
        fs::copy(paths.bin_dir.join(name), &to).ctx(&format!("cannot copy {name}"))?;
        lines.push(format!("copied {name}"));
    }
    for (name, text) in [("microspace.toml", defaults), ("SYSTEM-PROMPT.md", prompt), ("microspace.local.toml", &local_config())] {
        fs::write(config.join(name), text).ctx(&format!("cannot write {name}"))?;
    }
    fs::set_permissions(config.join("secrets"), fs::Permissions::from_mode(0o700)).ctx("cannot protect secrets/")?;
    write_private(&config.join("secrets/credentials.toml"), &credentials).ctx("cannot write the credentials")?;
    lines.push(format!("wrote the config, with the {PROVIDER} API key (mode 600)"));
    // the new copy is whole: only now does it replace the last one
    let (current, previous) = (paths.current(), paths.previous());
    if current.exists() {
        let _ = fs::remove_dir_all(&previous);
        fs::rename(&current, &previous).ctx("cannot keep the last copy as emergency.prev")?;
        lines.push(format!("kept the last copy as {}", previous.display()));
    }
    fs::rename(&building, &current).ctx("cannot put the new copy in place")?;
    fs::create_dir_all(&paths.launcher_dir).ctx(&format!("cannot make {}", paths.launcher_dir.display()))?;
    let launcher = paths.launcher_dir.join(LAUNCHER);
    let _ = fs::remove_file(&launcher);
    fs::write(&launcher, launcher_script(&paths.state_dir)).ctx(&format!("cannot write {}", launcher.display()))?;
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o755)).ctx("cannot make the launcher executable")?;
    lines.push(format!("saved {}; start it with {LAUNCHER} ({LAUNCHER} --check to test it)", current.display()));
    Ok(lines)
}

/// the flag: save from this process's own install and say what was done
pub fn main() -> Fallible<i32> {
    let paths = Paths::live()?;
    for line in save(&paths, &microharness_config::config::tiers::shipped_defaults(), &microharness_config::config::prompt_file::shipped_file())? {
        println!("{line}");
    }
    Ok(0)
}

#[cfg(test)]
mod tests;
