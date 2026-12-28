//! `fx-microharness --usage`: the shared file's figures, for agents and the
//! human alike --- per source its status and when it was seen, then each
//! window's share used and its reset, in the local zone with the offset.
//! `--usage --json` prints the file as it is. With more than one Claude account
//! (`claude-accounts.json`) it names the active account first and ends with the
//! other accounts' last figures and extra usage (`claude_account::others_report`). The extra
//! usage after the windows is the active account's (`spend::file_for`).

use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

use microprotocol_util::clock::{days_from_civil, LocalTime};
use microprotocol::ui_events::{UsageLimits, UsageWindow};
use serde_json::{Map, Value};

use super::store;

/// the fast exit: print the report (or the file), and the exit code
pub fn main(json: bool) -> i32 {
    let now = LocalTime::now().epoch;
    let (mut out, mut err, code) = output(&store::path(), json, now);
    if !json {
        let home = microprotocol_util::locations::home_dir();
        let (text, note) = with_accounts(out, &microprotocol_util::locations::state_dir(), &home, now);
        out = text;
        err.push_str(&note);
    }
    print!("{out}");
    eprint!("{err}");
    code
}

/// the text form's account parts, at `now`: `out` with the active account's extra usage after it, and with
/// several accounts the `account:` line before it and the others' figures after; the second string is a
/// note for stderr. A record that cannot be read leaves the active account unknown: `out` is kept as it
/// is, with no extra usage, and the note says so
pub fn with_accounts(mut out: String, state: &Path, home: &Path, now: i64) -> (String, String) {
    let accounts = match microprotocol_util::claude_accounts::try_read_from(&state.join(microprotocol_util::claude_accounts::FILE_NAME)) {
        Ok(Some(accounts)) => accounts,
        Ok(None) => microprotocol_util::claude_accounts::Accounts::single_default(home),
        Err(why) => return (out, format!("the account record cannot be read ({why}), so the active account's extra usage is not shown\n")),
    };
    if let Some(spend) = crate::cores::spend::file_for(state, &accounts.active) {
        out.push_str(&crate::cores::spend::report(&spend, now)); // the active account's extra usage, after the windows
    }
    if accounts.accounts.len() > 1 {
        out = format!("account: {}\n{out}{}", crate::claude_account::shown(&accounts.active), crate::claude_account::others_report(&accounts, state, now));
    }
    (out, String::new())
}

/// what `--usage` prints for the file at `path`, at `now`: stdout, stderr, the exit code
pub fn output(path: &Path, json: bool, now: i64) -> (String, String, i32) {
    let none = format!("no usage figures yet: {} doesn't exist. only the claude core reports them, and a session \
                        on it saves them after each request\n", path.display());
    match std::fs::read_to_string(path) {
        Ok(text) if json => (text, String::new(), 0),
        Ok(_) => {
            let entries = store::read(path);
            if entries.is_empty() {
                (String::new(), format!("no usage figures in {}: it holds none it can read\n", path.display()), 1)
            } else {
                (render(&entries, now), String::new(), 0)
            }
        }
        Err(_) if json => (String::new(), none, 1),
        Err(_) => (none, String::new(), 0),
    }
}

/// the report of the file's entries, at `now`
pub fn render(entries: &Map<String, Value>, now: i64) -> String {
    let mut out = String::new();
    for (source, entry) in entries {
        match serde_json::from_value::<UsageLimits>(entry.clone()) {
            Ok(limits) => source_report(&mut out, &limits, now),
            Err(_) => out.push_str(&format!("{source}: unreadable figures\n")),
        }
    }
    out
}

/// one line's worth of a source's figures, the one formatter of `--usage` and `/claude-account`:
/// `5-hour 24% · resets 23:40+08:00, weekly 10%, seen 5 min ago`. A window rejected until a reset still ahead
/// reads `5-hour limited until 15:10+08:00`; one past its reset is never dropped: `5-hour free since 15:10+08:00`
/// (`weekly reset since …`). A status other than allowed is added, unless a window already says the limit
pub fn summary(limits: &UsageLimits, now: i64) -> String {
    let mut limited = false;
    let mut parts: Vec<String> = limits.windows.iter().map(|w| {
        let name = label(&w.name);
        let rejected = w.status.as_deref() == Some("rejected")
            || (limits.status.as_deref() == Some("rejected") && limits.limiting_window.as_deref() == Some(w.name.as_str()));
        match (w.resets_at, w.fraction()) {
            (Some(at), _) if at <= now => format!("{name} {}", reset(&w.name, at, now)),
            (Some(at), _) if rejected => {
                limited = true;
                format!("{name} limited until {}", when(at, now, false))
            }
            (Some(at), Some(f)) => format!("{name} {}% · resets {}", (f * 100.0).round() as i64, when(at, now, false)),
            (Some(at), None) => format!("{name} ? · resets {}", when(at, now, false)),
            (None, Some(f)) => format!("{name} {}%", (f * 100.0).round() as i64),
            (None, None) => format!("{name} ?"),
        }
    }).collect();
    if let Some(status) = limits.status.as_deref().filter(|s| *s != "allowed" && !(limited && *s == "rejected")) {
        parts.push(status.to_string());
    }
    parts.push(format!("seen {}", ago(now - limits.observed_at)));
    parts.join(", ")
}

fn source_report(out: &mut String, limits: &UsageLimits, now: i64) {
    let status = limits.status.as_deref().unwrap_or("no status");
    let mut head = format!("{}: {status}, seen {} ({})", limits.source, when(limits.observed_at, now, true), ago(now - limits.observed_at));
    if let Some(window) = limits.limiting_window.as_deref().filter(|_| status != "allowed") {
        head.push_str(&format!(", limited by {}", label(window)));
    }
    out.push_str(&head);
    out.push('\n');
    let width = limits.windows.iter().map(|w| label(&w.name).len() + 1).max().unwrap_or(0).max(8);
    for window in &limits.windows {
        out.push_str(&format!("  {}\n", window_line(window, width, now)));
    }
    if limits.windows.is_empty() {
        if let Some(at) = limits.resets_at {
            let name = limits.limiting_window.as_deref().map_or("the limit".to_string(), label);
            out.push_str(&format!("  {name}: {}\n", reset(limits.limiting_window.as_deref().unwrap_or(""), at, now)));
        }
    }
    if let Some(overage) = &limits.overage {
        let mut line = format!("  overage: {}", overage.status.as_deref().unwrap_or("no status"));
        if overage.in_use == Some(true) {
            line.push_str(", in use");
        }
        out.push_str(&line);
        out.push('\n');
    }
}

/// `5-hour   42%  resets 07:10+11:00`; a passed reset, `reset since …` and no share
fn window_line(window: &UsageWindow, width: usize, now: i64) -> String {
    let name = label(&window.name);
    let mut line = match window.resets_at {
        Some(at) if at <= now => format!("{name:<width$}{}", reset(&window.name, at, now)),
        _ => {
            let share = window.fraction().map_or("?".to_string(), |f| format!("{}%", (f * 100.0).round() as i64));
            let mut line = format!("{name:<width$}{share:>4}");
            if let Some(at) = window.resets_at {
                line.push_str(&format!("  {}", reset(&window.name, at, now)));
            }
            line
        }
    };
    if let Some(status) = window.status.as_deref().filter(|s| *s != "allowed") {
        line.push_str(&format!("  ({status})"));
    }
    line
}

/// a window's reset: `resets 07:10+11:00`; passed, `reset since …`, and for the 5-hour window
/// `free since …` (no window is open: the next request starts one)
fn reset(window: &str, at: i64, now: i64) -> String {
    match (at <= now, window) {
        (true, "five_hour") => format!("free since {}", when(at, now, false)),
        (true, _) => format!("reset since {}", when(at, now, false)),
        (false, _) => format!("resets {}", when(at, now, false)),
    }
}

/// a window's name as people say it: `five_hour` is 5-hour, `seven_day` weekly
pub fn label(name: &str) -> String {
    match name {
        "five_hour" => "5-hour".into(),
        "seven_day" => "weekly".into(),
        _ => match name.strip_prefix("seven_day_") {
            Some(rest) => format!("weekly {}", rest.replace('_', " ")),
            None => name.replace('_', " "),
        },
    }
}

fn local(epoch: i64) -> LocalTime {
    LocalTime::at(UNIX_EPOCH + Duration::from_secs(epoch.max(0) as u64))
}

fn offset(t: &LocalTime) -> String {
    let sign = if t.offset < 0 { '-' } else { '+' };
    let abs = t.offset.abs();
    format!("{sign}{:02}:{:02}", abs / 3600, abs % 3600 / 60)
}

const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

/// a moment in the local zone, with the offset: the time alone on `now`'s
/// day, with the weekday within six days of it, else with the date
pub fn when(epoch: i64, now: i64, seconds: bool) -> String {
    let (t, today) = (local(epoch), local(now));
    let day = days_from_civil(t.year, t.month, t.day);
    let time = if seconds { format!("{:02}:{:02}:{:02}", t.hour, t.minute, t.second) } else { format!("{:02}:{:02}", t.hour, t.minute) };
    let apart = (day - days_from_civil(today.year, today.month, today.day)).abs();
    let prefix = match apart {
        0 => String::new(),
        1..=6 => format!("{} ", WEEKDAYS[(day + 4).rem_euclid(7) as usize]),
        _ => format!("{:04}-{:02}-{:02} ", t.year, t.month, t.day),
    };
    format!("{prefix}{time}{}", offset(&t))
}

/// how long ago, roughly
pub fn ago(seconds: i64) -> String {
    match seconds {
        ..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", seconds / 60),
        3600..=86399 => match seconds % 3600 / 60 {
            0 => format!("{} h ago", seconds / 3600),
            minutes => format!("{} h {minutes} min ago", seconds / 3600),
        },
        _ => match seconds / 86400 {
            1 => "1 day ago".into(),
            days => format!("{days} days ago"),
        },
    }
}
