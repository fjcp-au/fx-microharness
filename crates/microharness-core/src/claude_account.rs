//! The Claude accounts' commands (fx-agents-arch's `2026-11-27-claude-accounts-design.md`, mitp's `docs/claude-accounts.md`):
//!
//! - `--add-claude-account NAME`: make `~/.claude-NAME/` (its `projects` a symlink to `~/.claude/projects`, so every
//!   account shares the session files), sign in with `claude auth login` under that directory (once per account,
//!   10 minutes at most), read the email from `claude auth status --json`, and record the account; a name that
//!   exists is signed in again. Nothing is recorded, and a directory this made is removed, when the sign-in is
//!   cancelled or times out, another account has the email, or no credentials are found
//! - `--claude-account NAME`: switch the active account; under the state folder's lock it moves `usage-limits.json`
//!   to the old account's file and the new account's file into place, then writes `active`
//! - `--claude-accounts [--json]`: the accounts, the active one marked, with their emails and last figures
//! - `/claude-account [NAME]`: the same list and the same switch from any transcript (`slash_lines`), with the
//!   switch's own words, the refusal of a limited account included
//! - `--remove-claude-account NAME`: forget an account, delete its directory (the symlink, never the shared
//!   sessions) and its figures file; never the active account, never the base account
//! - **The base account's name:** `~/.claude`'s account is shown as `anthropic1` (backlog 123640; fx-agents-arch's
//!   `2026-12-03-distinct-account-provider-names-design.md`), and typed as `anthropic1`, `anthropic` or `default`;
//!   the record, the usage files and the wire keep `default` (mitp's `shown`, `stored`); no other account may take
//!   one of those names (`is_reserved`)
//!
//! They run outside the seatbelt (they write the keychain's sign-in and `$(user-state)/`), and need no microspace.
//! `claude-accounts.json` is written only here, atomically, under the lock `cores::limits::store` shares with the
//! usage files. The writers read it strictly (`try_read_from`) and refuse a damaged file, naming it, so a write never
//! overwrites the other accounts; unknown keys are kept. Everything that touches `claude`, the keychain and the
//! clock is a parameter, so the tests run the commands on a scratch home and state folder with a fake `claude`.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use microharness_config::config::{Fallible, Fatal};
use microprotocol::ui_events::UsageLimits;
use microprotocol_util::claude_accounts::{self as accounts, Account, Accounts, DEFAULT_ACCOUNT, DEFAULT_SHOWN};
/// the name people see for the record's `name`, and its inverse for a typed one: mitp's one rule, `anthropic1` for
/// `default`, and `default` for `anthropic1`, `anthropic` or `default`
pub use microprotocol_util::claude_accounts::{shown, stored};
use serde_json::{json, Value};

use crate::cores::limits::{report, store};
use crate::cores::spend;

pub const ADD_USAGE: &str = "usage: fx-microharness --add-claude-account NAME";
pub const SWITCH_USAGE: &str = "usage: fx-microharness --claude-account NAME";
pub const LIST_USAGE: &str = "usage: fx-microharness --claude-accounts [--json]";
pub const REMOVE_USAGE: &str = "usage: fx-microharness --remove-claude-account NAME";

/// how long `claude auth login` may take before the command gives up
pub const LOGIN_TIMEOUT: Duration = Duration::from_secs(600);

/// the folder of an account's sessions, which every account shares by a link to the default account's: Claude Code's
/// `projects` (`links::CLAUDE_SESSIONS`, the one name the toolbox's own links use too). A unit test's fake home names
/// it `projects-test`, since the shipped deny on Claude transcripts (`.claude*/projects` anywhere under `~/`) refuses
/// the real name inside the sandbox (docs/testing.md)
pub(crate) const SESSIONS: &str = if cfg!(test) { "projects-test" } else { microharness_config::config::links::CLAUDE_SESSIONS };

/// how long `claude auth status` may take
const STATUS_TIMEOUT: Duration = Duration::from_secs(30);

/// where the commands work: the home directory (the config directories) and the state folder (the record, the usage files)
#[derive(Debug, Clone)]
pub struct Places {
    pub home: PathBuf,
    pub state: PathBuf,
}

impl Places {
    pub fn real() -> Places {
        Places { home: microprotocol_util::locations::home_dir(), state: microprotocol_util::locations::state_dir() }
    }

    /// `claude-accounts.json`
    pub fn file(&self) -> PathBuf {
        self.state.join(accounts::FILE_NAME)
    }

    /// `usage-limits.json`, the active account's figures
    fn main_usage(&self) -> PathBuf {
        self.state.join(store::FILE_NAME)
    }
}

/// what the commands ask of Claude Code and the keychain
pub trait Claude {
    /// sign in under the config directory `dir`: the browser opens and the human signs in
    fn login(&self, dir: &Path) -> Result<(), String>;
    /// the email `claude auth status --json` gives for `dir`
    fn email(&self, dir: &Path) -> Option<String>;
    /// whether `dir` has its credentials: the keychain entry Claude Code keeps, or `.credentials.json`
    fn has_credentials(&self, dir: &Path) -> bool;
}

/// the real `claude` on PATH, and the macOS keychain
pub struct RealClaude {
    pub home: PathBuf,
}

impl RealClaude {
    /// `claude ARGS` for the config directory `dir`: `default` leaves the variable unset, as the claude core does
    fn command(&self, dir: &Path, args: &[&str]) -> Result<Command, String> {
        let mut cmd = Command::new(crate::start_window::find_claude()?);
        cmd.args(args).env_remove("CLAUDE_CONFIG_DIR");
        if dir != accounts::default_dir(&self.home) {
            cmd.env("CLAUDE_CONFIG_DIR", dir);
        }
        Ok(cmd)
    }
}

/// wait for `child` up to `limit`: its exit status, or None when it ran out of time or a SIGTERM or ^C asked it to stop
/// (the child is killed either way; `login` tells the two apart by the abort flag). With `group`, the child leads its
/// own process group (`process_group(0)`), and that group is killed too: `claude auth login` leaves helpers behind
fn wait_for(child: &mut std::process::Child, limit: Duration, group: bool) -> Result<Option<std::process::ExitStatus>, String> {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            return Ok(Some(status));
        }
        if Instant::now() >= deadline || microprotocol_util::abort_requested() {
            if group {
                // SAFETY: the child is its group's leader (`process_group(0)`), so its pid is the group id
                unsafe { libc::killpg(child.id() as libc::pid_t, libc::SIGKILL) };
            }
            let _ = child.kill();
            let _ = child.wait();
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

impl Claude for RealClaude {
    fn login(&self, dir: &Path) -> Result<(), String> {
        use std::os::unix::process::CommandExt as _;
        let mut cmd = self.command(dir, &["auth", "login"])?;
        cmd.process_group(0); // its helpers die with it on a cancel or a timeout
        // the handlers are not restored after: `--add-claude-account` is a CLI path that exits (entry.rs), never a slash
        // command in a session, where it would replace the REPL's SIGINT handling
        // a SIGTERM or ^C cancels the wait (and the child with it), so the command ends with its cleanup, not mid-sign-in
        for sig in [libc::SIGTERM, libc::SIGINT] {
            microprotocol_util::install_abort_handler(sig);
        }
        microprotocol_util::take_abort(); // a signal from before this sign-in must not cancel it
        println!("signing in: Claude Code opens your browser; sign in there (this gives up after {} minutes)", LOGIN_TIMEOUT.as_secs() / 60);
        let mut child = cmd.spawn().map_err(|e| format!("cannot run claude: {e}"))?;
        match wait_for(&mut child, LOGIN_TIMEOUT, true)? {
            Some(status) if status.success() => Ok(()),
            Some(status) => Err(format!("the sign-in did not finish (claude auth login: {status})")),
            None if microprotocol_util::take_abort() => Err("the sign-in was cancelled".into()),
            None => Err(format!("the sign-in timed out after {} minutes", LOGIN_TIMEOUT.as_secs() / 60)),
        }
    }

    fn email(&self, dir: &Path) -> Option<String> {
        let mut cmd = self.command(dir, &["auth", "status", "--json"]).ok()?;
        let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
        let stdout = child.stdout.take()?;
        let reader = std::thread::spawn(move || {
            let mut text = String::new();
            let _ = std::io::Read::read_to_string(&mut std::io::BufReader::new(stdout), &mut text);
            text
        });
        let status = wait_for(&mut child, STATUS_TIMEOUT, false).ok()??;
        let text = reader.join().unwrap_or_default();
        status.success().then(|| email_from(&text)).flatten()
    }

    fn has_credentials(&self, dir: &Path) -> bool {
        accounts::credentials_file(dir).is_file() || self.keychain_has(&accounts::keychain_service_in(dir, &self.home))
    }
}

impl RealClaude {
    /// whether the macOS keychain has an item for `service`; `security` gets `STATUS_TIMEOUT`, and is killed after it
    #[cfg(target_os = "macos")]
    fn keychain_has(&self, service: &str) -> bool {
        let Ok(mut child) = Command::new("security").args(["find-generic-password", "-s", service])
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else { return false };
        wait_for(&mut child, STATUS_TIMEOUT, false).ok().flatten().is_some_and(|s| s.success())
    }

    /// there is no keychain to ask off macOS: credentials are in `.credentials.json`
    #[cfg(not(target_os = "macos"))]
    fn keychain_has(&self, _service: &str) -> bool {
        false
    }
}

/// the email in `claude auth status --json`'s output: `email`, else `account.email`, `user.email` or `emailAddress`
pub fn email_from(text: &str) -> Option<String> {
    let v: Value = serde_json::from_str(text.trim()).ok()?;
    let found = [v.get("email"), v.pointer("/account/email"), v.pointer("/user/email"), v.get("emailAddress")]
        .into_iter().flatten().filter_map(Value::as_str).map(str::trim).find(|e| !e.is_empty()).map(str::to_string);
    found
}

fn invalid_name(name: &str) -> String {
    format!("'{name}' is not a valid account name: 1 to 32 characters of a-z, 0-9 and -, starting with a letter or digit")
}

fn lock_error(state: &Path, e: std::io::Error) -> String {
    format!("cannot take the lock in {}: {e}", state.display())
}

/// the record, strictly, for a writer: no file is the one `default` account; a damaged file is refused, named
fn read_strict(p: &Places) -> Result<Accounts, String> {
    match accounts::try_read_from(&p.file()) {
        Ok(Some(record)) => Ok(record),
        Ok(None) => Ok(Accounts::single_default(&p.home)),
        Err(e) => Err(format!("cannot read the account record, so nothing was changed: {e}")),
    }
}

/// `record` into `claude-accounts.json`: a temporary file beside it, then a rename (call it under the lock)
fn write_record(p: &Places, record: &Accounts) -> Result<(), String> {
    let file = p.file();
    let text = serde_json::to_string_pretty(record).map_err(|e| e.to_string())? + "\n";
    let temporary = file.with_file_name(format!(".{}.{}.tmp", accounts::FILE_NAME, std::process::id()));
    std::fs::create_dir_all(&p.state).map_err(|e| format!("cannot write {}: {e}", file.display()))?;
    std::fs::write(&temporary, text).and_then(|()| std::fs::rename(&temporary, &file)).map_err(|e| {
        let _ = std::fs::remove_file(&temporary);
        format!("cannot write {}: {e}", file.display())
    })
}

fn names(record: &Accounts) -> String {
    ordered(record).into_iter().map(|n| shown(n)).collect::<Vec<_>>().join(", ")
}

/// the accounts' names as `/claude-account` lists them, for the slash commands' completion: the base account alone
/// when the record can't be read
pub fn completion_names() -> Vec<String> {
    match read_strict(&Places::real()) {
        Ok(record) => ordered(&record).into_iter().map(|n| shown(n).to_string()).collect(),
        Err(_) => vec![DEFAULT_SHOWN.to_string()],
    }
}

/// `--add-claude-account NAME`: the lines to print, or why not
pub fn add(p: &Places, claude: &dyn Claude, name: &str) -> Result<Vec<String>, String> {
    if accounts::is_reserved(name) {
        return Err(format!("'{DEFAULT_SHOWN}' is ~/.claude, the account Claude Code starts with: sign it in with `claude auth login`"));
    }
    if !accounts::is_valid_new_name(name) {
        return Err(invalid_name(name));
    }
    let dir = accounts::dir_for(&p.home, name).ok_or_else(|| invalid_name(name))?;
    let before = read_strict(p)?; // a damaged record refuses before anything is made
    let made = !dir.exists();
    let mut lines = prepare_dir(&p.home, &dir)?;
    let result = sign_in(p, claude, name, &dir, &before);
    match result {
        Ok(more) => {
            lines.extend(more);
            Ok(lines)
        }
        Err(why) => {
            if made {
                let _ = std::fs::remove_dir_all(&dir); // the symlink goes, not the sessions it points to
            }
            Err(why)
        }
    }
}

/// make `dir` and its `projects` symlink to the default account's; lines for anything unusual
fn prepare_dir(home: &Path, dir: &Path) -> Result<Vec<String>, String> {
    let mut lines = Vec::new();
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot make {}: {e}", dir.display()))?;
    let shared = accounts::default_dir(home).join(SESSIONS);
    std::fs::create_dir_all(&shared).map_err(|e| format!("cannot make {}: {e}", shared.display()))?;
    let link = dir.join(SESSIONS);
    match link.symlink_metadata() {
        Err(_) => std::os::unix::fs::symlink(&shared, &link).map_err(|e| format!("cannot link {} to {}: {e}", link.display(), shared.display()))?,
        Ok(m) if m.file_type().is_symlink() => {}
        Ok(_) => lines.push(format!("note: {} is a real folder, not a link to {}: this account's sessions are kept apart", link.display(), shared.display())),
    }
    Ok(lines)
}

/// the sign-in, the checks and the record, for an account whose directory is made
fn sign_in(p: &Places, claude: &dyn Claude, name: &str, dir: &Path, before: &Accounts) -> Result<Vec<String>, String> {
    claude.login(dir)?;
    let email = claude.email(dir);
    // the default account's email, when it isn't known yet: it is how a second sign-in to the same account is caught
    let default_email = if before.accounts.get(DEFAULT_ACCOUNT).is_none_or(|a| a.email.is_none()) { claude.email(&accounts::default_dir(&p.home)) } else { None };
    if !claude.has_credentials(dir) {
        let service = accounts::keychain_service_in(dir, &p.home);
        return Err(format!("the sign-in left no credentials: no keychain entry '{service}' and no {}; nothing was recorded", accounts::credentials_file(dir).display()));
    }
    let mut notes = Vec::new();
    let recorded = store::with_lock(&p.state, || -> Result<Accounts, String> {
        let mut record = read_strict(p)?;
        if let Some(a) = record.accounts.get_mut(DEFAULT_ACCOUNT).filter(|a| a.email.is_none()) {
            a.email = default_email.clone();
        }
        if let Some(e) = &email {
            if let Some((other, _)) = record.accounts.iter().find(|(n, a)| n.as_str() != name && a.email.as_deref().is_some_and(|x| x.eq_ignore_ascii_case(e))) {
                return Err(format!("{e} is already the account '{other}': nothing was recorded (sign in as a different Claude account)"));
            }
        }
        let extra = record.accounts.get(name).map(|a| a.extra.clone()).unwrap_or_default();
        record.accounts.insert(name.to_string(), Account { dir: dir.to_string_lossy().into_owned(), email: email.clone(), extra });
        write_record(p, &record)?;
        Ok(record)
    }).map_err(|e| lock_error(&p.state, e)).and_then(|recorded| recorded).map_err(|why| {
        // the browser sign-in worked, so Claude Code has put its item in the keychain; nothing here removes it
        format!("{why}; the sign-in's keychain item '{}' is left: remove it in Keychain Access", accounts::keychain_service_in(dir, &p.home))
    })?;
    match &email {
        Some(e) => notes.push(format!("account '{name}' ({e}) is recorded: config directory {}", dir.display())),
        None => notes.push(format!("account '{name}' is recorded, but `claude auth status` gave no email: config directory {}", dir.display())),
    }
    notes.push(format!("accounts: {}; the active one is '{}'", names(&recorded), shown(&recorded.active)));
    notes.push(format!("switch to it with: fx-microharness --claude-account {name}"));
    Ok(notes)
}

/// the moment a limit on `entries` (the usage file's figures) lifts, when one of them is rejected and its reset is
/// still ahead of `now`: figures past their reset count as not rejected
pub fn limited_until(entries: &serde_json::Map<String, Value>, now: i64) -> Option<i64> {
    entries.values().filter_map(|e| serde_json::from_value::<UsageLimits>(e.clone()).ok())
        .filter(|l| l.status.as_deref() == Some("rejected"))
        .filter_map(|l| l.resets_at).filter(|at| *at > now).max()
}

/// `--claude-account NAME`: the lines to print, or why not
pub fn switch(p: &Places, name: &str, now: i64) -> Result<Vec<String>, String> {
    let name = stored(name);
    if !accounts::is_valid_name(name) {
        return Err(invalid_name(name));
    }
    let main = p.main_usage();
    let (was, limited) = store::with_lock(&p.state, || -> Result<(String, Option<i64>), String> {
        let mut record = read_strict(p)?;
        if !record.accounts.contains_key(name) {
            return Err(format!("no account named '{}' --- accounts: {}; add one with fx-microharness --add-claude-account NAME", shown(name), names(&record)));
        }
        let was = record.active.clone();
        if was == name {
            // a re-run on the active account is "check again now": the stamp is what the macro harness's resume queue watches
            record.switched_at = Some(now);
            write_record(p, &record)?;
            return Ok((was, None));
        }
        // the figures follow the account: the old one's to its own file, the new one's into place
        let mut done: Vec<(PathBuf, PathBuf)> = Vec::new();
        // undoing is best effort; what could not be put back is said, in the words to add to the error
        let undo = |done: &[(PathBuf, PathBuf)]| -> String {
            done.iter().rev().filter_map(|(from, to)| {
                std::fs::rename(from, to).err().map(|e| format!("; could not move {} back to {}: {e}", from.display(), to.display()))
            }).collect()
        };
        let mut moves = Vec::new();
        if let (true, Some(old_file)) = (main.exists(), accounts::usage_file_for(&p.state, &was)) {
            moves.push((main.clone(), old_file));
        }
        if let Some(new_file) = accounts::usage_file_for(&p.state, name).filter(|f| f.exists()) {
            moves.push((new_file, main.clone()));
        }
        for (from, to) in moves {
            if let Err(e) = std::fs::rename(&from, &to) {
                let left = undo(&done);
                return Err(format!("cannot move {} to {}: {e}{left}", from.display(), to.display()));
            }
            done.push((to, from));
        }
        record.active = name.to_string();
        record.switched_at = Some(now);
        if let Err(e) = write_record(p, &record) {
            return Err(format!("{e}{}", undo(&done)));
        }
        Ok((was, limited_until(&store::read(&main), now)))
    }).map_err(|e| lock_error(&p.state, e))??;
    if was == name {
        return Ok(vec![format!("'{}' is already the active account", shown(name))]);
    }
    let mut lines = vec![format!("active Claude account: {} (was {}); every agent moves to it as its next turn begins", shown(name), shown(&was))];
    lines.push(match limited {
        Some(at) => format!("work is limited until {}; agents stay held", report::when(at, now, false)),
        None => "agents held at a usage limit carry on".to_string(),
    });
    Ok(lines)
}

/// `--remove-claude-account NAME`: the lines to print, or why not
pub fn remove(p: &Places, name: &str) -> Result<Vec<String>, String> {
    if accounts::is_reserved(name) {
        return Err(format!("'{DEFAULT_SHOWN}' is ~/.claude, the account Claude Code starts with: it can't be removed"));
    }
    if !accounts::is_valid_name(name) {
        return Err(invalid_name(name));
    }
    let account = store::with_lock(&p.state, || -> Result<Account, String> {
        let mut record = read_strict(p)?;
        if record.active == name {
            return Err(format!("'{name}' is the active account: switch to another first (fx-microharness --claude-account NAME)"));
        }
        let Some(account) = record.accounts.remove(name) else {
            return Err(format!("no account named '{name}' --- accounts: {}", names(&record)));
        };
        write_record(p, &record)?;
        if let Some(file) = accounts::usage_file_for(&p.state, name) {
            let _ = std::fs::remove_file(file);
        }
        Ok(account)
    }).map_err(|e| lock_error(&p.state, e))??;
    let dir = PathBuf::from(&account.dir);
    let mut lines = vec![format!("account '{name}' is forgotten")];
    let own_sessions = dir.join(SESSIONS).symlink_metadata().is_ok_and(|m| !m.file_type().is_symlink());
    if accounts::dir_for(&p.home, name).as_deref() == Some(dir.as_path()) && own_sessions {
        // deleting the folder would delete this account's own sessions with it
        lines.push(format!("{} is left as it is: its 'projects' is a real folder, with this account's own sessions in it (delete the folder by hand when you are sure)", dir.display()));
    } else if accounts::dir_for(&p.home, name).as_deref() == Some(dir.as_path()) {
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => lines.push(format!("deleted {} (its sessions are shared with ~/.claude and stay)", dir.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => lines.push(format!("could not delete {}: {e}", dir.display())),
        }
    } else {
        lines.push(format!("its directory {} is not one the suite made: left as it is", dir.display()));
    }
    lines.push(format!("its sign-in stays in the keychain: remove the item '{}' in Keychain Access", accounts::keychain_service_in(&dir, &p.home)));
    Ok(lines)
}

/// an account's last figures: the active account's are in `usage-limits.json`, the others' in their own file
fn figures(p: &Places, record: &Accounts, name: &str) -> serde_json::Map<String, Value> {
    store::file_for(&p.state, &record.active, name).map(|f| store::read(&f)).unwrap_or_default()
}

/// the names in the order the commands show them: the base account first, then the rest
fn ordered(record: &Accounts) -> Vec<&String> {
    record.accounts.keys().filter(|n| *n == DEFAULT_ACCOUNT).chain(record.accounts.keys().filter(|n| *n != DEFAULT_ACCOUNT)).collect()
}

/// each source's one-line figures of an account: `5-hour 42%, weekly 10%, seen 5 min ago`; with several sources each
/// is named; no text when there are none
fn summaries(entries: &serde_json::Map<String, Value>, now: i64) -> Vec<String> {
    let many = entries.len() > 1;
    entries.iter().map(|(source, entry)| match serde_json::from_value::<UsageLimits>(entry.clone()) {
        Ok(limits) if many => format!("{source}: {}", report::summary(&limits, now)),
        Ok(limits) => report::summary(&limits, now),
        Err(_) => format!("{source}: unreadable figures"),
    }).collect()
}

/// `--claude-accounts`: the accounts under the line `Claude Code accounts:`, the active one marked with `*`, then a note
/// for each account recorded under a reserved name, which no command can reach
pub fn list(p: &Places, json: bool, now: i64) -> Result<String, String> {
    let record = match accounts::try_read_from(&p.file()) {
        Ok(Some(r)) => r,
        Ok(None) => Accounts::single_default(&p.home),
        Err(e) => return Err(format!("cannot read the account record: {e}")),
    };
    if json {
        let list: Vec<Value> = ordered(&record).into_iter().map(|name| {
            let account = &record.accounts[name];
            json!({"name": shown(name), "dir": account.dir, "email": account.email, "active": *name == record.active,
                   "usage": figures(p, &record, name).into_values().collect::<Vec<_>>()})
        }).collect();
        return Ok(serde_json::to_string_pretty(&json!({"active": shown(&record.active), "accounts": list})).map_err(|e| e.to_string())? + "\n");
    }
    let width = record.accounts.keys().map(|n| shown(n).len()).max().unwrap_or(0);
    let mut out = String::from("Claude Code accounts:\n");
    for name in ordered(&record) {
        let account = &record.accounts[name];
        let mark = if *name == record.active { '*' } else { ' ' };
        let usage = summaries(&figures(p, &record, name), now);
        let usage = if usage.is_empty() { "no figures yet".to_string() } else { usage.join("; ") };
        out.push_str(&format!("{mark} {:<width$}  {}  {usage}\n", shown(name), account.email.as_deref().unwrap_or("(email unknown)")));
    }
    for name in record.accounts.keys().filter(|n| *n != DEFAULT_ACCOUNT && accounts::is_reserved(n)) {
        out.push_str(&format!("note: the account recorded as '{name}' can't be reached: '{name}' now names {DEFAULT_SHOWN}; remove it with an older fx-microharness\n"));
    }
    Ok(out)
}

/// what `--usage` adds after the active account's figures: the other accounts' last figures and extra usage
/// (`cores::spend::file_for`'s file), with their age
pub fn others_report(record: &Accounts, state: &Path, now: i64) -> String {
    let p = Places { home: microprotocol_util::locations::home_dir(), state: state.to_path_buf() };
    let mut out = String::new();
    for name in ordered(record).into_iter().filter(|n| **n != record.active) {
        let mut usage = summaries(&figures(&p, record, name), now);
        let spend = spend::file_for(state, name).and_then(|f| spend::read(&f));
        usage.extend(spend.map(|s| spend::summary(&s, now)));
        let name = shown(name);
        if usage.is_empty() {
            out.push_str(&format!("  {name}: no figures yet\n"));
        }
        usage.iter().for_each(|u| out.push_str(&format!("  {name}: {u}\n")));
    }
    if out.is_empty() { out } else { format!("other accounts:\n{out}") }
}

/// `/claude-account [NAME]` in any transcript: bare, the accounts with their usage and the active one marked; with a
/// name, the switch `--claude-account NAME` makes, in the same words (so a limited account is refused the same way)
pub fn slash_lines(p: &Places, arg: &str, now: i64) -> Result<Vec<String>, String> {
    let arg = arg.trim();
    if arg.is_empty() {
        let mut lines: Vec<String> = list(p, false, now)?.lines().map(str::to_string).collect();
        lines.push("/claude-account NAME makes it the active account: every agent on Claude Code moves to it as its next turn begins".to_string());
        return Ok(lines);
    }
    if arg.contains(char::is_whitespace) {
        return Err(SLASH_USAGE.to_string());
    }
    switch(p, arg, now)
}

const SLASH_USAGE: &str = "usage: /claude-account [NAME]";

/// `/claude-account [NAME]`: shown through the event layer, on the real home and state folder
pub fn slash(arg: &str) {
    use microharness_events::events::{self, Event, Severity, Voice};
    match slash_lines(&Places::real(), arg, now()) {
        Ok(lines) => lines.iter().for_each(|l| microharness_events::outline!("{l}")),
        Err(why) => events::emit(Event::Notice { text: format!("[ERROR: {why}]"), voice: Voice::Harness, blank_after: false, separate: true,
                                                 severity: Severity::Error }),
    }
}

fn now() -> i64 {
    microprotocol_util::clock::LocalTime::now().epoch
}

fn fail(why: String) -> Fatal {
    Fatal::Message(format!("error: {why}"))
}

/// `fx-microharness --add-claude-account NAME`
pub fn add_main(args: &[String]) -> Fallible<i32> {
    let [name] = args else { return Err(Fatal::Message(ADD_USAGE.into())) };
    let p = Places::real();
    let claude = RealClaude { home: p.home.clone() };
    add(&p, &claude, name).map_err(fail).map(|lines| {
        lines.iter().for_each(|l| println!("{l}"));
        0
    })
}

/// `fx-microharness --claude-account NAME`
pub fn switch_main(args: &[String]) -> Fallible<i32> {
    let [name] = args else { return Err(Fatal::Message(SWITCH_USAGE.into())) };
    switch(&Places::real(), name, now()).map_err(fail).map(|lines| {
        lines.iter().for_each(|l| println!("{l}"));
        0
    })
}

/// `fx-microharness --claude-accounts [--json]`
pub fn list_main(args: &[String]) -> Fallible<i32> {
    let json = match args {
        [] => false,
        [flag] if flag == "--json" => true,
        _ => return Err(Fatal::Message(LIST_USAGE.into())),
    };
    list(&Places::real(), json, now()).map_err(fail).map(|text| {
        print!("{text}");
        0
    })
}

/// `fx-microharness --remove-claude-account NAME`
pub fn remove_main(args: &[String]) -> Fallible<i32> {
    let [name] = args else { return Err(Fatal::Message(REMOVE_USAGE.into())) };
    remove(&Places::real(), name).map_err(fail).map(|lines| {
        lines.iter().for_each(|l| println!("{l}"));
        0
    })
}

#[cfg(test)]
mod tests;
