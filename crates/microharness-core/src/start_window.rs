//! `fx-microharness --start-window`: open the Claude subscription's next 5-hour window.
//!
//! The window starts at the first request after the last one reset, so the cheapest way to get
//! the most from it is a tiny request the moment the last one is over. This is one shot, safe to
//! run as often as you like: it reads the account's figures (`$(user-state)/usage-limits.json`,
//! which `--usage` reports) and does nothing unless all three hold --- `[usage] start-window` is
//! on, the local time is inside `[usage] start-window-hours`, and the 5-hour window's reset has
//! passed (no window is open). Then it sends one request through Claude Code (a one-word prompt,
//! the cheapest model, no tools, no session kept), outside the sandbox, as the claude core is
//! logged in, and saves the rate-limit figures it brings back as a claude-core session does.
//!
//! The decision (`decide`) takes the figures and the clock as arguments, so tests never send a request.

use std::io::{BufReader, Read};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use microprotocol_util::clock::LocalTime;
use microprotocol_sandbox::config_tiers;
use microprotocol::ui_events::{UsageLimits, USAGE_SOURCE_CLAUDE_SUBSCRIPTION};
use serde_json::{Map, Value};

use microharness_config::config::{tiers, Fallible, Fatal};
use crate::cores::limits::{report, store};

/// the 5-hour window's name in the figures
const FIVE_HOUR: &str = "five_hour";

/// the most the request may take
const TIMEOUT: Duration = Duration::from_secs(120);

/// `[usage]`'s settings
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub enabled: bool,
    /// the hours a window may be opened in, local minutes of the day: from (included) to (excluded);
    /// from after to means over midnight
    pub hours: (u32, u32),
}

/// `HH:MM-HH:MM` as minutes of the day
pub fn parse_hours(text: &str) -> Option<(u32, u32)> {
    let minutes = |t: &str| -> Option<u32> {
        let (h, m) = t.trim().split_once(':')?;
        let (h, m) = (h.parse::<u32>().ok()?, m.parse::<u32>().ok()?);
        (h < 24 && m < 60).then_some(h * 60 + m)
    };
    let (from, to) = text.split_once('-')?;
    let (from, to) = (minutes(from)?, minutes(to)?);
    (from != to).then_some((from, to))
}

impl Settings {
    /// from the merged settings' `[usage]` (missing keys: off, 07:00-23:00)
    pub fn from_settings(settings: &Map<String, Value>) -> Fallible<Settings> {
        let table = settings.get("usage").and_then(Value::as_object);
        let key = |name: &str| table.and_then(|t| t.get(name));
        let file = |name: &str| config_tiers_file(name);
        let enabled = match key("start-window") {
            None => false,
            Some(Value::Bool(b)) => *b,
            Some(other) => return Err(Fatal::Message(format!(
                "error: invalid [usage] start-window in {}: {other} --- expected true or false", file("start-window")))),
        };
        let hours = match key("start-window-hours") {
            None => (7 * 60, 23 * 60),
            Some(Value::String(s)) => parse_hours(s).ok_or_else(|| Fatal::Message(format!(
                "error: invalid [usage] start-window-hours in {}: \"{s}\" --- expected \"HH:MM-HH:MM\" (local time, the two differ)",
                file("start-window-hours"))))?,
            Some(other) => return Err(Fatal::Message(format!(
                "error: invalid [usage] start-window-hours in {}: {other} --- expected \"HH:MM-HH:MM\"", file("start-window-hours")))),
        };
        Ok(Settings { enabled, hours })
    }

    fn inside(&self, minute_of_day: u32) -> bool {
        let (from, to) = self.hours;
        if from < to { (from..to).contains(&minute_of_day) } else { minute_of_day >= from || minute_of_day < to }
    }

    fn hours_text(&self) -> String {
        let at = |m: u32| format!("{:02}:{:02}", m / 60, m % 60);
        format!("{}-{}", at(self.hours.0), at(self.hours.1))
    }
}

fn config_tiers_file(key: &str) -> String {
    tiers::file_of(&["usage", key])
}

/// what a run does
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// `[usage] start-window` is off
    Off,
    /// a window is open, until this epoch second
    Open(i64),
    /// the local time is outside `start-window-hours`
    Outside,
    /// send the request
    Go,
}

/// when the claude subscription's 5-hour window resets, per the figures; None when they don't say
pub fn five_hour_reset(limits: &UsageLimits) -> Option<i64> {
    limits.windows.iter().find(|w| w.name == FIVE_HOUR).and_then(|w| w.resets_at)
        .or_else(|| limits.resets_at.filter(|_| limits.limiting_window.as_deref() == Some(FIVE_HOUR)))
}

/// the decision at `now` (epoch seconds), `minute_of_day` local, over the file's figures
pub fn decide(entries: &Map<String, Value>, settings: &Settings, now: i64, minute_of_day: u32) -> Decision {
    if !settings.enabled {
        return Decision::Off;
    }
    let reset = entries.get(USAGE_SOURCE_CLAUDE_SUBSCRIPTION)
        .and_then(|entry| serde_json::from_value::<UsageLimits>(entry.clone()).ok())
        .and_then(|limits| five_hour_reset(&limits));
    if let Some(at) = reset.filter(|at| *at > now) {
        return Decision::Open(at);
    }
    if settings.inside(minute_of_day) { Decision::Go } else { Decision::Outside }
}

/// the last rate-limit figures in Claude Code's stream-json output, seen at `now`
pub fn parse_output(text: &str, now: i64) -> Option<UsageLimits> {
    text.lines().filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter_map(|v| UsageLimits::from_claude_rate_limit(&v, now).filter(|_| v.get("type").and_then(Value::as_str) == Some("rate_limit_event")))
        .next_back()
}

/// why a result line failed, if it did
fn failure(text: &str) -> Option<String> {
    let result = text.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|v| v.get("type").and_then(Value::as_str) == Some("result"))?;
    result.get("is_error").and_then(Value::as_bool).filter(|e| *e)?;
    Some(result.get("result").and_then(Value::as_str).unwrap_or("Claude Code reported an error").to_string())
}

/// the first `claude` on PATH
pub(crate) fn find_claude() -> Result<std::path::PathBuf, String> {
    std::env::var_os("PATH")
        .and_then(|paths| std::env::split_paths(&paths).map(|d| d.join("claude")).find(|p| p.is_file()))
        .ok_or_else(|| "claude is not on PATH --- install Claude Code".to_string())
}

/// the smallest request, through Claude Code as the claude core runs it: its stream-json output
fn send_request() -> Result<String, String> {
    let claude = find_claude()?;
    let mut cmd = Command::new(&claude);
    cmd.args(["-p", "ok", "--output-format", "stream-json", "--verbose", "--tools", "", "--setting-sources", "",
              "--strict-mcp-config", "--no-session-persistence", "--model", "haiku"])
        .current_dir(std::env::temp_dir()).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null())
        .env("DISABLE_AUTOUPDATER", "1").env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1");
    // the subscription's login pays for it, not an API key some shell exported
    for var in ["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_BASE_URL"] {
        cmd.env_remove(var);
    }
    // the window opened is the active Claude account's (the one `usage-limits.json` holds): `default` leaves the
    // variable unset, as the claude core does
    cmd.env_remove("CLAUDE_CONFIG_DIR");
    if let Some(dir) = microprotocol_util::claude_accounts::config_dir_env() {
        cmd.env("CLAUDE_CONFIG_DIR", dir);
    }
    let mut child = cmd.spawn().map_err(|e| format!("cannot start {}: {e}", claude.display()))?;
    let stdout = child.stdout.take().ok_or("claude's stdout")?;
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = BufReader::new(stdout).read_to_string(&mut text);
        text
    });
    let deadline = Instant::now() + TIMEOUT;
    while child.try_wait().map_err(|e| e.to_string())?.is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err("the request timed out".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(reader.join().unwrap_or_default())
}

/// the fast exit: one shot; prints one line; the exit code (0 but for a real failure)
pub fn main() -> Fallible<i32> {
    // (loading the tiers asks for the macrospace, found from the launch directory)
    microprotocol_util::freeze_microspace(None);
    let mut problems = Vec::new();
    let (loaded, _) = tiers::load(None, &mut problems)?;
    let settings = Settings::from_settings(&config_tiers::merge_settings(&loaded))?;
    let path = store::path();
    let now = LocalTime::now();
    let (out, code) = run(&path, &settings, &now, send_request);
    println!("{out}");
    Ok(code)
}

/// one run over the figures at `path`, at `now`; `send` makes the request: the line to print, the exit code
pub fn run(path: &Path, settings: &Settings, now: &LocalTime, send: impl FnOnce() -> Result<String, String>) -> (String, i32) {
    let entries = store::read(path);
    match decide(&entries, settings, now.epoch, now.hour * 60 + now.minute) {
        Decision::Off => ("start-window: turned off ([usage] start-window)".into(), 0),
        Decision::Open(at) => (format!("start-window: a window is open until {}", report::when(at, now.epoch, false)), 0),
        Decision::Outside => (format!("start-window: outside the hours ({})", settings.hours_text()), 0),
        Decision::Go => match send() {
            Err(e) => (format!("start-window: failed: {e}"), 1),
            Ok(text) => match parse_output(&text, now.epoch) {
                None => (format!("start-window: failed: {}", failure(&text).unwrap_or_else(|| "the request brought back no rate-limit figures".into())), 1),
                Some(limits) => {
                    let saved = store::write(path, &limits);
                    let until = five_hour_reset(&limits).map_or("(unknown)".to_string(), |at| report::when(at, now.epoch, false));
                    match saved {
                        Ok(_) => (format!("start-window: opened a window: it resets {until}"), 0),
                        Err(e) => (format!("start-window: opened a window (resets {until}), but the figures weren't saved to {}: {e}", path.display()), 1),
                    }
                }
            },
        },
    }
}

#[cfg(test)]
mod tests;
