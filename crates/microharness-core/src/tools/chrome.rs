//! The `chrome-…` tools: a real, visible Google Chrome driven by the toolbox's broker
//! (`fx-microtoolbox --chrome-broker`, which holds Chrome's pipe on a socket in the state directory).
//!
//! Each is a built-in the toolbox runs, with no sandboxed form; this side owns the human's part:
//! - **every call is approved**, the prompt saying what the call does and, for a navigation or a
//!   read, on which host; the five-minute pass (`5`) never covers one, and a pass opened by another
//!   tool never lets one through (`pass_covers` is false for them, and nothing here asks it)
//! - **the read pass:** at the prompt for a `chrome-read`, `chrome-screenshot`, `chrome-tabs` or a
//!   `scroll` on a usable host, `r` also approves those calls on that host until the agent's session
//!   ends, a new conversation starts or a `chrome-close` succeeds. The host is the one the model names, lowercased and compared exactly (no subdomains); the
//!   toolbox refuses a call whose live tab is on another host, so the pass is checked against the
//!   page and not the claim. A call with no usable host is never covered
//! - **one Chrome session per agent session:** the first call starts the broker (the toolbox does),
//!   and the session's end (`end_session`) stops it and takes the read pass with it
//! - a screenshot comes back as an attachment, as `read-binary` gives one

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use microprotocol::TOOLBOX_BIN;
use microprotocol_sandbox::scripts::read_pass_covers;
use serde_json::{Map, Value};

use microharness_events::events::{self, Attention, Event};
use microharness_events::gates::{self, ChromeAnswer};

use super::{declined, dumps_indent_unicode, gate_ended, say_network_route, spawn_executor, toolbox_path, Interrupted, ToolResult};
use microprotocol_util::pyfmt::{py_str, truthy};

/// a call has gone to the broker this session, so the session's end stops it
static USED: AtomicBool = AtomicBool::new(false);

/// how long `--stop` has to end the broker
const STOP_PATIENCE: Duration = crate::cores::STOP_GRACE;

/// the tool `tool` (its bare name, `chrome-…`) called with `args`: approved by the human (or covered
/// by the read pass he opened), then run by the toolbox
pub fn call(tool: &str, args: &Map<String, Value>) -> ToolResult {
    let Some(timeout) = shipped_timeout(tool) else {
        return Ok(format!("error: {TOOLBOX_BIN} has no {tool}: broken install").into());
    };
    let host = stated_host(tool, args);
    let covered = covered_by_read_pass(tool, args, host.as_deref());
    let what = summary(tool, args);
    events::emit(events::tool_banner("CHROME", &what, if covered { Attention::Plain } else { Attention::Stop }));
    events::emit(Event::Narration { text: format!("drives Chrome: {what} (UNSANDBOXED)") });
    if !covered {
        let offered = read_pass_host(tool, args, host.as_deref());
        if offered.is_some() {
            notice(&read_pass_hint(tool, host.as_deref()));
        }
        let detail = if args.is_empty() { what.clone() } else { dumps_indent_unicode(&Value::Object(args.clone()), 2) };
        let answer = chrome_gate(&format!("{tool}: {what}"), &detail, offered.as_deref())?;
        if !answer.approved {
            return Ok(declined("command", &answer.comment).into());
        }
        if answer.read_pass {
            gates::grant_chrome_read_pass(if tool == "chrome-tabs" { None } else { host.as_deref() });
        }
    }
    USED.store(true, Ordering::SeqCst);
    let result = spawn_executor(tool, args, false, Some(false), timeout);
    if tool == "chrome-close" && result.is_ok() {
        gates::end_chrome_session(); // Chrome may be gone (the last tab closed): the read pass goes with it, the narrower way
    }
    result
}

/// the Chrome session is over (the agent session ends, or a new conversation starts): the broker is
/// stopped, when a call ever reached it, and the read pass is gone. The toolbox's own owner check ends
/// the broker too when the long-lived toolbox serves the session; this covers one that does not
pub fn end_session() {
    gates::end_chrome_session();
    if !USED.swap(false, Ordering::SeqCst) {
        return;
    }
    let Some(toolbox) = toolbox_path() else { return };
    let argv = vec![toolbox.to_string_lossy().into_owned(), "--chrome-broker".to_string(), "--stop".to_string()];
    let env = microharness_config::config::environ();
    let _ = microprotocol_util::spawn_child(&argv, None, STOP_PATIENCE, Some(&env)); // best effort: it ends on its own at its idle limit
}

/// a tool's own timeout (the toolbox's shipped front matter)
fn shipped_timeout(tool: &str) -> Option<u64> {
    let dirs = microprotocol_sandbox::scripts::script_dirs("unsafe-scripts").ok()?;
    microprotocol_sandbox::scripts::load_scripts(&dirs).ok()?.0.iter().find(|s| s.name == tool).map(|s| s.timeout)
}

fn notice(text: &str) {
    events::emit(Event::Notice { text: text.into(), voice: events::Voice::Harness, blank_after: false, separate: false,
                                 severity: events::Severity::Info });
}

// --- the gate ---------------------------------------------------------------------------

/// the chrome prompt: `y` and `5` approve this call (the `5` opens no pass), `r` where offered
/// approves it and opens the read pass, anything else declines. `read_pass_host` is how the front end is
/// told `r` is offered (see `read_pass_host`)
fn chrome_gate(command: &str, detail: &str, read_pass_host: Option<&str>) -> Result<ChromeAnswer, Interrupted> {
    say_network_route();
    #[cfg(test)]
    {
        if let Some(answer) = super::hooks::CHROME_GATE.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            return answer(command, detail, read_pass_host).map(|raw| gates::chrome_verdict(&raw, read_pass_host.is_some()));
        }
        if super::hooks::GATE.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
            let (approved, comment) = super::gate(command, detail)?;
            return Ok(ChromeAnswer { approved, comment, read_pass: false });
        }
    }
    match gates::approve_chrome(command, detail, read_pass_host) {
        // declined without a word because the client hung up: it was never asked, and the call never ran
        Ok(answer) if !answer.approved && answer.comment.is_empty() && crate::ui::jsonl_mode::hung_up() => {
            crate::resume::mark_unrun();
            Err(Interrupted)
        }
        Ok(answer) => Ok(answer),
        Err(end) => Err(gate_ended(end)),
    }
}

/// the read pass is live for this call: the call is of a covered kind, on a host the human granted
/// (`chrome-tabs`: once any was granted). No usable host on a call that needs one: never covered
fn covered_by_read_pass(tool: &str, args: &Map<String, Value>, host: Option<&str>) -> bool {
    if !read_pass_kind(tool, args) {
        return false;
    }
    if tool == "chrome-tabs" {
        return gates::chrome_read_pass_live(None);
    }
    host.is_some_and(|h| gates::chrome_read_pass_live(Some(h)))
}

/// what the prompt tells the front end when it offers `r`: the host the pass would cover (a covered kind
/// of call with a host to grant it for), or empty for `chrome-tabs`, which has none (its pass is per
/// Chrome session); `None` when `r` is not offered
fn read_pass_host(tool: &str, args: &Map<String, Value>, host: Option<&str>) -> Option<String> {
    if !read_pass_kind(tool, args) {
        return None;
    }
    if tool == "chrome-tabs" {
        return Some(String::new());
    }
    host.map(str::to_string)
}

fn read_pass_kind(tool: &str, args: &Map<String, Value>) -> bool {
    read_pass_covers(tool, &Value::Object(args.clone()))
}

/// the line said above a prompt that offers `r`
fn read_pass_hint(tool: &str, host: Option<&str>) -> String {
    match (tool, host) {
        ("chrome-tabs", _) | (_, None) => "[chrome: answer r to list the tabs without asking until this agent's session ends, a new conversation \
                                           starts or a chrome-close succeeds; y approves this call alone]".to_string(),
        (_, Some(host)) => format!("[chrome: answer r to approve read-only calls (read, screenshot, tabs, scroll) on {host} --- exactly that host \
                                    --- until this agent's session ends, a new conversation starts or a chrome-close succeeds; y approves this call alone]"),
    }
}

// --- what the prompt says ---------------------------------------------------------------

/// a string argument that has something in it
fn str_arg<'a>(args: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
}

/// the argument as the prompt shows it (a tab id may arrive as a number)
fn shown_arg(args: &Map<String, Value>, key: &str) -> Option<String> {
    args.get(key).filter(|v| truthy(v)).map(py_str)
}

/// the host this call is on, by the tool: the host the model names for a read, a screenshot or an
/// action, the URL's host for an open; None for no usable one (the call is then never covered, and
/// the toolbox refuses what it cannot match)
fn stated_host(tool: &str, args: &Map<String, Value>) -> Option<String> {
    match tool {
        "chrome-open" => url_host(str_arg(args, "url")?),
        "chrome-read" | "chrome-screenshot" | "chrome-act" => host_name(args.get("host")?.as_str()?),
        _ => None,
    }
}

/// a host name as the read pass compares it: lowercase, no scheme or port, ASCII letters, digits,
/// `.`, `-` and `_` only; anything else (an empty name, a port, a path, an IP literal in brackets,
/// non-ASCII or escaped text) is not usable, so it never matches and never widens a pass
pub fn host_name(raw: &str) -> Option<String> {
    let host = raw.to_ascii_lowercase();
    let usable = !host.is_empty() && host.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
    usable.then_some(host)
}

/// the host of an `http` or `https` URL the way a browser reads it (a backslash ends the authority as a
/// slash does; what comes before the last `@` is the user, not the host), or None for anything else,
/// a URL with whitespace or a control character in it, or a host `host_name` refuses
pub fn url_host(url: &str) -> Option<String> {
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let (scheme, rest) = url.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let authority = &rest[..rest.find(['/', '\\', '?', '#']).unwrap_or(rest.len())];
    let hostport = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = match hostport.rsplit_once(':') {
        Some((host, port)) if port.chars().all(|c| c.is_ascii_digit()) => host,
        Some(_) => return None,
        None => hostport,
    };
    host_name(host)
}

/// what the call does, in a line for the banner and the prompt: the action, and the host for a
/// navigation or a read
fn summary(tool: &str, args: &Map<String, Value>) -> String {
    let host = || str_arg(args, "host").unwrap_or("(no host given)").to_string();
    let tab = shown_arg(args, "tab").map(|t| format!(" in tab {t}")).unwrap_or_default();
    match tool {
        "chrome-open" => {
            let url = str_arg(args, "url").unwrap_or("(no url given)");
            let on = url_host(url).map_or_else(|| "(host not recognised)".to_string(), |h| format!("host {h}"));
            let purpose = str_arg(args, "purpose").map(|p| format!(" --- purpose: {p}")).unwrap_or_default();
            if args.get("sign_in").is_some_and(truthy) {
                format!("open {url} ({on}) in Chrome WITHOUT debugging, for you to sign in by hand{purpose}")
            } else {
                let tab = if args.get("new_tab").is_some_and(truthy) { " in a new tab" } else { "" };
                format!("open {url} ({on}){tab}{purpose}")
            }
        }
        "chrome-read" => {
            let format = str_arg(args, "format").unwrap_or("markdown");
            format!("read the page on host {} as {format}{tab}", host())
        }
        "chrome-screenshot" => {
            let full = if args.get("full_page").is_some_and(truthy) { "the full page" } else { "the viewport" };
            format!("screenshot {full} on host {}{tab}", host())
        }
        "chrome-act" => {
            let action = str_arg(args, "action").unwrap_or("(no action given)");
            let element = str_arg(args, "element").map(|e| format!(" element {e:?}")).unwrap_or_default();
            let target = shown_arg(args, "ref").map(|r| format!(" ref {r}")).unwrap_or_default();
            let text = args.get("text").and_then(Value::as_str).filter(|t| !t.is_empty()).map(|t| format!(" text {t:?}")).unwrap_or_default();
            format!("{action}{element}{target}{text} on host {}{tab}", host())
        }
        "chrome-tabs" => "list the open tabs".to_string(),
        _ => match shown_arg(args, "tab") {
            Some(tab) => format!("close tab {tab}"),
            None => "close every tab and quit Chrome".to_string(),
        },
    }
}

#[cfg(test)]
mod tests;
