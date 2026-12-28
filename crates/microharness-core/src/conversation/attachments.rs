//! `/attachments`: the current conversation's stored attachments, and the way
//! out of a conversation an oversized one poisons. The micro core re-reads
//! each attachment from `attachments/` at every request and skips a missing
//! file, so moving a file aside (drop) or re-encoding it in place (shrink)
//! changes the very next request, with no restart and no record rewrite.
//! Both keep the original: `attachments/dropped/` and `attachments/originals/`,
//! and `restore` puts it back. A PNG or JPEG over the long side is shrunk the
//! same way when it is stored (`shrink_on_store`), so `restore` undoes that too.
//! On the claude core, drop, shrink and restore are refused: Claude Code keeps
//! the images it was sent in its own session, so the files change nothing it sends.

use std::path::{Path, PathBuf};
use std::process::Command;

use microprotocol::entry::Entry;
use serde_json::Value;

use crate::conversation;
use microharness_events::record;
use microharness_events::outline;
use microharness_events::events::{self, Event, Severity, Voice};

/// the long side an image is fitted to, when stored and by a shrink (as Claude Code resizes images; the user, 2026-12-04)
pub const SHRINK_LONG_SIDE: u32 = 2000;
/// where a dropped attachment waits, under the conversation's attachments/
pub const DROPPED_DIR: &str = "dropped";
/// where a shrunk attachment's original waits
pub const ORIGINALS_DIR: &str = "originals";
pub const SIPS: &str = "/usr/bin/sips";

/// one attachment the current segment names: the tool result it went with
#[derive(Debug, Clone, PartialEq)]
pub struct Attachment {
    pub seq: Option<u64>,
    pub tool: String,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Sent,
    Dropped,
    Shrunk,
    Missing,
}

/// the attachments in context: every name on a `tool_result` of the current
/// segment, in order (the numbers `/attachments` shows count from 1)
pub fn in_context(entries: &[Entry]) -> Vec<Attachment> {
    entries.iter().filter(|e| e.kind() == "tool_result").flat_map(|e| {
        let names: Vec<String> = e.get("attachments").and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
        names.into_iter().map(|name| Attachment { seq: e.seq(), tool: e.str_field("tool").to_string(), name })
    }).collect()
}

fn dir() -> PathBuf {
    conversation::attachments_dir()
}

/// a name as stored: a plain file name, never a path out of the store
fn plain(name: &str) -> bool {
    !name.is_empty() && !name.contains('/') && name != "." && name != ".."
}

pub fn state(name: &str) -> State {
    let dir = dir();
    if !plain(name) {
        State::Missing
    } else if dir.join(DROPPED_DIR).join(name).is_file() {
        State::Dropped
    } else if !dir.join(name).is_file() {
        State::Missing
    } else if dir.join(ORIGINALS_DIR).join(name).is_file() {
        State::Shrunk
    } else {
        State::Sent
    }
}

/// the file a listing describes: the stored one, or the dropped one
fn current_file(name: &str) -> PathBuf {
    match state(name) {
        State::Dropped => dir().join(DROPPED_DIR).join(name),
        _ => dir().join(name),
    }
}

// --- reading an image's pixel size from its header -----------------------------------

fn be16(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from(u16::from_be_bytes(b.get(i..i + 2)?.try_into().ok()?)))
}

fn le16(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?)))
}

fn le24(b: &[u8], i: usize) -> Option<u32> {
    let s = b.get(i..i + 3)?;
    Some(u32::from(s[0]) | u32::from(s[1]) << 8 | u32::from(s[2]) << 16)
}

/// (format, width, height) from the first bytes of a PNG, JPEG, GIF or WebP;
/// None for anything else (a PDF, a truncated file)
pub fn image_size(b: &[u8]) -> Option<(&'static str, u32, u32)> {
    if b.starts_with(b"\x89PNG\r\n\x1a\n") && b.get(12..16) == Some(b"IHDR") {
        let w = u32::from_be_bytes(b.get(16..20)?.try_into().ok()?);
        let h = u32::from_be_bytes(b.get(20..24)?.try_into().ok()?);
        return Some(("PNG", w, h));
    }
    if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        return Some(("GIF", le16(b, 6)?, le16(b, 8)?));
    }
    if b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP") {
        return match b.get(12..16)? {
            b"VP8 " => Some(("WebP", le16(b, 26)? & 0x3fff, le16(b, 28)? & 0x3fff)),
            b"VP8L" => {
                let bits = u32::from_le_bytes(b.get(21..25)?.try_into().ok()?);
                Some(("WebP", (bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1))
            }
            b"VP8X" => Some(("WebP", le24(b, 24)? + 1, le24(b, 27)? + 1)),
            _ => None,
        };
    }
    if b.starts_with(&[0xff, 0xd8]) {
        let mut i = 2;
        while i + 4 <= b.len() {
            if b[i] != 0xff {
                return None;
            }
            let marker = b[i + 1];
            if marker == 0xff {
                i += 1; // fill byte
                continue;
            }
            let len = be16(b, i + 2)? as usize;
            let sof = (0xc0..=0xcf).contains(&marker) && !matches!(marker, 0xc4 | 0xc8 | 0xcc);
            if sof {
                return Some(("JPEG", be16(b, i + 7)?, be16(b, i + 5)?));
            }
            i += 2 + len;
        }
    }
    None
}

/// the header bytes are enough for every format above (a JPEG's SOF can sit
/// behind a large EXIF block, so read generously)
fn image_size_of(path: &Path) -> Option<(&'static str, u32, u32)> {
    use std::io::Read;
    let mut head = Vec::new();
    microharness_convos::confined::open_file(path).ok()?.take(1 << 20).read_to_end(&mut head).ok()?;
    image_size(&head)
}

/// bytes, decimal units, as Finder shows them
pub fn human_bytes(n: u64) -> String {
    match n {
        n if n >= 1_000_000 => format!("{:.1} MB", n as f64 / 1e6),
        n if n >= 1_000 => format!("{:.0} KB", n as f64 / 1e3),
        n => format!("{n} B"),
    }
}

/// "PNG 4032×3024, 6.1 MB" --- or the suffix and size for a non-image
fn describe(path: &Path) -> String {
    let bytes = std::fs::symlink_metadata(path).map(|m| m.len()).unwrap_or(0);
    match image_size_of(path) {
        Some((format, w, h)) => format!("{format} {w}×{h}, {}", human_bytes(bytes)),
        None => {
            let suffix = path.extension().map(|e| e.to_string_lossy().to_uppercase()).unwrap_or_else(|| "file".into());
            format!("{suffix}, {}", human_bytes(bytes))
        }
    }
}

/// why a stored file may be refused: over the long side, or over the size the
/// core sends at all
fn warnings(path: &Path) -> Vec<String> {
    let mut out = Vec::new();
    if let Some((_, w, h)) = image_size_of(path) {
        if w.max(h) > SHRINK_LONG_SIDE {
            out.push(format!("over {SHRINK_LONG_SIDE} px"));
        }
    }
    if std::fs::symlink_metadata(path).is_ok_and(|m| m.len() > microprotocol_util::ATTACHMENT_MAX_BYTES) {
        out.push("too big to send: the core skips it".into());
    }
    out
}

// --- the command ----------------------------------------------------------------------

const USAGE: &str = "usage: /attachments [drop|shrink|restore <n>] --- bare, list this agent's attachments in context";

/// the attachments in the context the agent's core is sent: on the emergency provider, the emergency context's
fn in_view() -> Vec<Attachment> {
    in_context(&record::entries_for_send(microharness_config::config::inference::emergency_active().is_some()))
}

pub fn handle(args: &[&str]) {
    let attachments = in_view();
    match args {
        [] => list(&attachments),
        [verb, n] => {
            let Some(a) = n.parse::<usize>().ok().filter(|n| *n >= 1).and_then(|n| attachments.get(n - 1)) else {
                return refuse(format!("no attachment {n}: /attachments lists {} (numbered from 1)", attachments.len()));
            };
            let verb = verb.to_lowercase();
            let outcome = match verb.as_str() {
                "drop" | "shrink" | "restore" if crate::cores::current() == crate::cores::Core::Claude => Err(no_effect_on_the_claude_core(&verb)),
                "drop" => drop_one(&a.name),
                "shrink" => shrink(&a.name),
                "restore" => restore(&a.name),
                _ => Err(USAGE.to_string()),
            };
            match outcome {
                Ok(text) => outline!("[{text}]"),
                Err(text) => refuse(text),
            }
        }
        _ => refuse(USAGE.to_string()),
    }
}

/// why drop, shrink and restore are refused on the claude core
fn no_effect_on_the_claude_core(verb: &str) -> String {
    format!("{verb} has no effect on the claude core: Claude Code keeps every image it was sent in its own session and sends it \
             again itself (resized to 2000 px), so changing the stored file changes nothing it sends")
}

fn refuse(text: String) {
    events::emit(Event::Notice { text: format!("[ERROR: {text}]"), voice: Voice::Harness, blank_after: false, separate: false,
                                 severity: Severity::Error });
}

fn list(attachments: &[Attachment]) {
    if attachments.is_empty() {
        outline!("no attachments in this agent's context");
        return;
    }
    outline!("attachments in this agent's context (/attachments drop|shrink|restore <n>):");
    for (i, a) in attachments.iter().enumerate() {
        let path = current_file(&a.name);
        let seq = a.seq.map_or("-".to_string(), |s| s.to_string());
        let mut notes: Vec<String> = match state(&a.name) {
            State::Sent => warnings(&path),
            State::Dropped => vec!["dropped: not sent".into()],
            State::Shrunk => vec!["shrunk: original kept".into()],
            State::Missing => vec!["missing: not sent".into()],
        };
        let what = if state(&a.name) == State::Missing { "file gone".to_string() } else { describe(&path) };
        notes.retain(|n| !n.is_empty());
        let notes = if notes.is_empty() { String::new() } else { format!(" --- {}", notes.join("; ")) };
        outline!("  {}. {}  ({} at entry {seq}) {what}{notes}", i + 1, a.name, a.tool);
    }
}

fn rename(from: &Path, to: &Path) -> Result<(), String> {
    if let Some(parent) = to.parent() {
        conversation::make_dirs_in_agent(parent).map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    std::fs::rename(from, to).map_err(|e| format!("cannot move {} to {}: {e}", from.display(), to.display()))
}

/// move the file aside: the core finds it gone and sends the result without it
pub fn drop_one(name: &str) -> Result<String, String> {
    match state(name) {
        State::Dropped => return Err(format!("{name} is already dropped (/attachments restore puts it back)")),
        State::Missing => return Err(format!("{name} is not in this agent's attachments/ (nothing to drop)")),
        State::Sent | State::Shrunk => {}
    }
    let what = describe(&dir().join(name));
    rename(&dir().join(name), &dir().join(DROPPED_DIR).join(name))?;
    Ok(format!("dropped {name} ({what}): no longer sent to the model; kept in attachments/{DROPPED_DIR}/"))
}

/// re-encode an image to SHRINK_LONG_SIDE on its long side, keeping the original
pub fn shrink(name: &str) -> Result<String, String> {
    match state(name) {
        State::Dropped => return Err(format!("{name} is dropped (/attachments restore it first)")),
        State::Missing => return Err(format!("{name} is not in this agent's attachments/ (nothing to shrink)")),
        State::Shrunk => return Err(format!("{name} is already shrunk (/attachments restore puts the original back)")),
        State::Sent => {}
    }
    let path = dir().join(name);
    let Some((_, w, h)) = image_size_of(&path) else {
        return Err(format!("{name} is not an image this can read (PNG, JPEG, GIF or WebP)"));
    };
    if w.max(h) <= SHRINK_LONG_SIDE {
        return Err(format!("{name} is {w}×{h}: it already fits {SHRINK_LONG_SIDE} px"));
    }
    let change = keep_and_resize(name, &path)?;
    Ok(format!("shrunk {name}: {change}; the original is kept in attachments/{ORIGINALS_DIR}/"))
}

/// fit a newly stored PNG or JPEG to SHRINK_LONG_SIDE, keeping the original as `shrink` does, so `/attachments restore`
/// undoes it; any other format, or an image that fits, is left as it is. Ok(true) when it shrank; Err when it could
/// not, the original left in place
pub fn shrink_on_store(name: &str) -> Result<bool, String> {
    if state(name) != State::Sent {
        return Ok(false);
    }
    let path = dir().join(name);
    match image_size_of(&path) {
        Some(("PNG" | "JPEG", w, h)) if w.max(h) > SHRINK_LONG_SIDE => keep_and_resize(name, &path).map(|_| true),
        _ => Ok(false),
    }
}

/// copy the stored file into `attachments/originals/`, then re-encode it in place; on a failed re-encode the original
/// goes back. Ok is the change, "before → after"
fn keep_and_resize(name: &str, path: &Path) -> Result<String, String> {
    let before = describe(path);
    let original = dir().join(ORIGINALS_DIR).join(name);
    if let Some(parent) = original.parent() {
        conversation::make_dirs_in_agent(parent).map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    // copied through the no-follow walk: an undeclared link is refused, never copied
    let kept = microharness_convos::confined::open_file(path).and_then(|mut from| {
        let mut to = std::fs::File::create(&original)?;
        std::io::copy(&mut from, &mut to).map(|_| ())
    });
    if let Err(e) = kept {
        // a part copy would read as Shrunk, and restore would put it over the good file; Sent means none was there
        let _ = std::fs::remove_file(&original);
        return Err(format!("cannot keep the original of {name}: {e}"));
    }
    if let Err(why) = resize(path) {
        let _ = std::fs::rename(&original, path); // the original, untouched, back in place
        return Err(format!("could not shrink {name}: {why}"));
    }
    Ok(format!("{before} → {}", describe(path)))
}

/// re-encode an image in place, SHRINK_LONG_SIDE on its long side, in its own
/// format (macOS's sips: no image crate in the tree)
pub fn resize(path: &Path) -> Result<(), String> {
    match Command::new(sips()).arg("-Z").arg(SHRINK_LONG_SIDE.to_string()).arg(path).output() {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => Err(String::from_utf8_lossy(&out.stderr).trim().to_string()),
        Err(e) => Err(format!("cannot run {}: {e}", sips().display())),
    }
}

/// undo a drop or a shrink
pub fn restore(name: &str) -> Result<String, String> {
    let (from, done) = match state(name) {
        State::Dropped => (dir().join(DROPPED_DIR).join(name), "sent to the model again"),
        State::Shrunk => (dir().join(ORIGINALS_DIR).join(name), "the original is sent again"),
        _ => return Err(format!("{name} is neither dropped nor shrunk (nothing to restore)")),
    };
    rename(&from, &dir().join(name))?;
    Ok(format!("restored {name}: {done}"))
}

#[cfg(not(test))]
fn sips() -> PathBuf {
    PathBuf::from(SIPS)
}

#[cfg(test)]
pub(crate) static SIPS_OVERRIDE: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

#[cfg(test)]
fn sips() -> PathBuf {
    SIPS_OVERRIDE.lock().expect("sips lock").clone().unwrap_or_else(|| PathBuf::from(SIPS))
}

// --- prevention: a provider's refusal points here ---------------------------------------

/// a model error that reads like a refusal of an image's size
pub fn is_image_size_refusal(text: &str) -> bool {
    let t = text.to_lowercase();
    t.contains("image") && ["dimension", "pixel", "too large", "exceed", "too big", "maximum", "max allowed"].iter().any(|w| t.contains(w))
}

/// a model error that reads like a request too big for its route: the
/// connection cut while the body was still going (a proxy such as Portkey
/// answering early and closing), or the size refused by status (413)
pub fn is_upload_size_failure(text: &str) -> bool {
    let t = text.to_lowercase();
    ["broken pipe", "connection reset", "payload too large", "request entity too large"].iter().any(|w| t.contains(w))
        || regex::Regex::new(r"(^|[^0-9.])413([^0-9]|$)").expect("413 regex").is_match(&t)
}

/// the images in context, still sent: (number as `/attachments` shows it, name)
fn images_sent(attachments: &[Attachment]) -> Vec<(usize, String)> {
    attachments.iter().enumerate()
        .filter(|(_, a)| state(&a.name) == State::Sent && image_size_of(&dir().join(&a.name)).is_some())
        .map(|(i, a)| (i + 1, a.name.clone()))
        .collect()
}

/// the hint after such a refusal: the attachments in context that look to
/// blame, and the command that frees the conversation. A size refusal earns
/// it always; an upload failure (`is_upload_size_failure`) only when the
/// context carries an image
pub fn refusal_hint(text: &str) -> Option<String> {
    if !is_image_size_refusal(text) {
        if !is_upload_size_failure(text) {
            return None;
        }
        let images = images_sent(&in_view());
        if images.is_empty() {
            return None;
        }
        let named: Vec<String> = images.iter().map(|(n, name)| format!("{n}. {name} ({})", describe(&dir().join(name)))).collect();
        return Some(format!("[the request may be too large for the provider's route, and it carries images: {} --- \
                             /attachments shrink <n> or drop <n> makes it smaller]", named.join(", ")));
    }
    let suspects: Vec<String> = in_view().iter().enumerate()
        .filter(|(_, a)| state(&a.name) == State::Sent && !warnings(&dir().join(&a.name)).is_empty())
        .map(|(i, a)| format!("{}. {} ({})", i + 1, a.name, describe(&dir().join(&a.name))))
        .collect();
    Some(if suspects.is_empty() {
        "[the provider refused an image: /attachments lists this agent's, and /attachments drop <n> or shrink <n> \
         frees it]".to_string()
    } else {
        format!("[the provider refused an image; likely: {} --- /attachments shrink <n> or drop <n> frees the agent's context]",
                suspects.join(", "))
    })
}

#[cfg(test)]
mod tests;
