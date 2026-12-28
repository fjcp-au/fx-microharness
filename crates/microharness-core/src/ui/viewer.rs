//! Viewers and editors: `/file-view` and `/file-edit` ask the
//! macro harness to show a file to the human, or to open it for them to edit.
//!
//! A viewer or editor session is the macro harness's (fx-microprotocol's
//! docs/viewer-protocol.md and docs/editor-protocol.md): MICA only resolves
//! the path, checks it, and emits `open-file-viewer` or `open-file-editor`.
//! It does so only under a harness that said, in its `harness` line, that it
//! starts that kind; nothing here closes one. A harness offering editors also
//! tells MICA which files are open in them (the `editors` line), and a write
//! to one of those files gets a note on its result (`editor_note`).

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use microprotocol::ui_events::{Request, HARNESS_FEATURE_EDITOR, HARNESS_FEATURE_VIEWER, HARNESS_FEATURE_VIEWER_WINDOW};
use microharness_config::config::links;
use microharness_convos::confined;
use microprotocol_util::{locations, sessionlog, workdir};
use serde_json::{json, Map, Value};

use microharness_events::events::{self, Event, Severity, Voice};

/// how the line a successful `/file-view` shows starts; the path follows
pub const OPENED: &str = "Opened a viewer: ";
/// how the line a successful `/file-edit` shows starts; the path follows
pub const OPENED_EDITOR: &str = "Opened an editor: ";

/// `/file-view`'s word, before the path, for a viewer in a new window of its own
pub const WINDOW_FLAG: &str = "--window";

/// the refusal of `--window` under a harness that doesn't name `viewer-window`
pub const NO_WINDOW: &str = "this harness can't open a new window --- update fx-macroharness, or leave out window";

/// what the `file-view` tool answers the agent for the viewer of `path` it asked for: the harness started it, but
/// whether FXMacroscope shows it isn't known here, so the answer says "asked" (the transcript keeps `OPENED`)
pub fn asked(path: &str, window: bool) -> String {
    if window {
        format!("Asked FXMacroscope to show {path} in a new window (not on the phone); it opens behind any other app the user is using")
    } else {
        format!("Asked FXMacroscope to show {path} beside your transcript, in each window where you are selected")
    }
}

/// the largest file an editor opens (fx-agents-arch's editor-sessions-design.md)
pub const EDITOR_MAX_BYTES: u64 = 5 * 1024 * 1024;

/// the note a write's result carries when its file is open in an editor
pub const EDITOR_NOTE: &str = "note: this file is open in the human's editor; their edits save within a second, \
                               so read it again before editing it further";

/// what the file is opened in
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Viewer,
    Editor,
}

impl Kind {
    /// the slash command, without its slash
    pub fn command(self) -> &'static str {
        match self {
            Kind::Viewer => "file-view",
            Kind::Editor => "file-edit",
        }
    }

    /// the type of the event that asks the harness to open it
    pub fn event_type(self) -> &'static str {
        match self {
            Kind::Viewer => "open-file-viewer",
            Kind::Editor => "open-file-editor",
        }
    }

    fn noun(self) -> &'static str {
        match self {
            Kind::Viewer => "viewer",
            Kind::Editor => "editor",
        }
    }

    fn a_noun(self) -> &'static str {
        match self {
            Kind::Viewer => "a viewer",
            Kind::Editor => "an editor",
        }
    }

    fn feature(self) -> &'static str {
        match self {
            Kind::Viewer => HARNESS_FEATURE_VIEWER,
            Kind::Editor => HARNESS_FEATURE_EDITOR,
        }
    }

    fn opened(self) -> &'static str {
        match self {
            Kind::Viewer => OPENED,
            Kind::Editor => OPENED_EDITOR,
        }
    }

    fn event(self, path: String, window: bool) -> Event {
        match self {
            Kind::Viewer => Event::OpenFileViewer { path, window },
            Kind::Editor => Event::OpenFileEditor { path },
        }
    }

    fn usage(self) -> &'static str {
        match self {
            Kind::Viewer => "usage: /file-view [--window] <path> --- show a file of this microspace to the human in a viewer \
                             (the path as the file tools take it: relative to the working directory, or absolute); \
                             --window: in a new window of its own",
            Kind::Editor => "usage: /file-edit <path> --- open a text file of this microspace in an editor, for the \
                             human (the path as the file tools take it: relative to the working directory, or absolute)",
        }
    }
}

/// the `harness` line, once the harness that spawned this MICA has sent it
static HARNESS: Mutex<Option<Request>> = Mutex::new(None);

/// the files open in the harness's editors, relative to the microspace root
static EDITORS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// a session starts under no harness until one says otherwise, with no editors open
pub fn reset() {
    *HARNESS.lock().expect("harness lock") = None;
    microharness_events::audit::set_hosted(false);
    EDITORS.lock().expect("editors lock").clear();
}

/// the inbound `harness` line: remember what the harness offers, and follow the path-only links it says are fenced
/// (each line replaces the last: one without `fenced_links` follows none); the harness counts this MICA's shells by its
/// `hello` from now, so the record it wrote alone is dropped
pub fn heard(harness: Request) {
    if let Request::Harness { features, version, fenced_links } = &harness {
        sessionlog::log("harness", json!({"features": features, "version": version, "fenced_links": fenced_links}));
        // the harness writes the approvals a client answers into the audit log: this agent writes none of those
        microharness_events::audit::set_hosted(true);
        // a session loads its config before it reads a line; a test may hear one with none loaded
        if microharness_config::config::is_loaded() {
            links::set_fenced(&microharness_config::config::cfg().toolbox.links, fenced_links);
        } else {
            links::remember_fenced(fenced_links);
        }
        crate::fenced_record::drop_record();
    }
    *HARNESS.lock().expect("harness lock") = Some(harness);
    // whether it offers `agent-shells` is part of the toolbox's identity line
    crate::cores::toolhost::sync_identity();
}

/// a macro harness has spoken: it owns resuming a limited agent, so MICA sets no timer of its own
pub fn harness_attached() -> bool {
    HARNESS.lock().expect("harness lock").is_some()
}

/// FXMacroscope is this MICA's front end: its launch carried a `harness` line, or one has come since; what decides
/// "run alone" (the fenced-links record and notice, OAuth's NeedsFxmacroscope) with no race against a line still on its way
pub fn under_fxmacroscope() -> bool {
    crate::restart::launched_under_harness() || harness_attached()
}

/// the path-only links the latest `harness` line fences (fx-microprotocol's `docs/links.md`): the ones this
/// session may follow and pass on; None when no harness has spoken
pub fn fenced_links() -> Option<Vec<String>> {
    match HARNESS.lock().expect("harness lock").as_ref()? {
        Request::Harness { fenced_links, .. } => Some(fenced_links.clone()),
        _ => Some(Vec::new()),
    }
}

/// what a re-executed MICA needs to hear again (the client sends its
/// `harness` and `editors` lines once, at the start): both, as one JSON text;
/// None when no harness has spoken
pub fn carry() -> Option<String> {
    let harness = serde_json::to_value(HARNESS.lock().expect("harness lock").as_ref()?).ok()?;
    let editors = EDITORS.lock().expect("editors lock").clone();
    Some(json!({"harness": harness, "editors": editors}).to_string())
}

/// the other half of `carry`: restore both exactly as if the lines had arrived
pub fn restore(carried: &str) {
    let Ok(carried) = serde_json::from_str::<Value>(carried) else { return };
    if let Some(harness) = carried.get("harness").and_then(|h| serde_json::from_value::<Request>(h.clone()).ok()) {
        heard(harness);
    }
    if let Some(paths) = carried.get("editors").and_then(|e| serde_json::from_value::<Vec<String>>(e.clone()).ok()) {
        if !paths.is_empty() {
            editors_open(paths);
        }
    }
}

/// the `fenced_links` of a carried `harness` line (`carry`'s text): read at launch, before the config loads; None when the
/// text holds no `harness` line
pub fn carried_fenced_links(carried: &str) -> Option<Vec<String>> {
    let carried = serde_json::from_str::<Value>(carried).ok()?;
    match serde_json::from_value::<Request>(carried.get("harness")?.clone()).ok()? {
        Request::Harness { fenced_links, .. } => Some(fenced_links),
        _ => None,
    }
}

/// the inbound `editors` line: the whole set of files open in editors now
pub fn editors_open(paths: Vec<String>) {
    sessionlog::log("editors", json!({"paths": paths}));
    *EDITORS.lock().expect("editors lock") = paths;
}

/// the harness that spawned this MICA offers `feature` (`HARNESS_FEATURE_*`);
/// false with no harness line
pub fn harness_offers(feature: &str) -> bool {
    HARNESS.lock().expect("harness lock").as_ref().is_some_and(|harness| harness.harness_offers(feature))
}

/// a harness (a hub) spawned this MICA and has sent its line; false under none
pub fn has_harness() -> bool {
    HARNESS.lock().expect("harness lock").is_some()
}

/// why no `kind` can open here, or None under a harness that starts them
fn unavailable(kind: Kind) -> Option<String> {
    let noun = kind.noun();
    match HARNESS.lock().expect("harness lock").as_ref() {
        Some(harness) if harness.harness_offers(kind.feature()) => None,
        Some(_) => Some(format!("the harness running this agent has no {noun}s --- update fx-macroharness")),
        None => Some(format!("{noun}s need the macro harness: open this microspace in an FXMacroscope macrospace window (a \
                              plain terminal or a direct connection has nowhere to show a file)")),
    }
}

/// the file `arg` names, as its path relative to the microspace root: `arg`
/// is absolute, `~/…`, `$/…` (the root), a long form (`$(microspace-config)/…`),
/// or relative to the conversation's working directory, as the file tools
/// read it. It must be an existing file inside the microspace, reached past
/// only the links the walk takes (system, start folder or declared ones)
fn resolve(arg: &str, kind: Kind) -> Result<(String, PathBuf), String> {
    let root = PathBuf::from(locations::microspace_root());
    let path = given_path(arg)?;
    let real = confined::real_path(&path).map_err(|e| match confined::link_refused(&e) {
        Some(refused) => format!("{refused}; {}", links::declare_hint(&links::entry_line(&refused.path, &refused.target, refused.target.is_dir()))),
        None => format!("no such file: {arg} ({})", path.display()),
    })?;
    let a_noun = kind.a_noun();
    let outside = || format!("{arg} is outside the microspace ({}) --- {a_noun} opens only this microspace's files",
                             root.display());
    let relative = crate::workdir::under_root(&real).ok_or_else(outside)?;
    if real.is_dir() {
        return Err(format!("{arg} is a directory --- {a_noun} opens one file"));
    }
    if !real.is_file() {
        return Err(format!("{arg} is not a regular file"));
    }
    Ok((relative, real))
}

/// the path `arg` names, unresolved: its leading root expanded as the file
/// tools expand it (`$/…`, `~/…`, or a long form such as `$(macrospace)/…`;
/// an unknown name, or a root with no value here is the
/// error), then absolute, or relative to the conversation's working directory
fn given_path(arg: &str) -> Result<PathBuf, String> {
    let expanded = microprotocol_util::roots::expand_tool_path(arg).map_err(|e| e.to_string())?;
    if Path::new(&expanded).is_absolute() {
        return Ok(PathBuf::from(expanded));
    }
    let root = PathBuf::from(locations::microspace_root());
    Ok(workdir::resolve(&root, &crate::workdir::current()).join(expanded))
}

/// an editor opens UTF-8 text (a byte-order mark allowed) up to
/// `EDITOR_MAX_BYTES`; why not otherwise
fn editable(arg: &str, real: &Path) -> Result<(), String> {
    let viewer = "/file-view shows it";
    let mut file = confined::open_file(real).map_err(|e| format!("cannot read {arg}: {e}"))?;
    let size = file.metadata().map_err(|e| format!("cannot read {arg}: {e}"))?.len();
    if size > EDITOR_MAX_BYTES {
        return Err(format!("{arg} is {:.1} MB, over an editor's 5 MB --- {viewer}", size as f64 / (1024.0 * 1024.0)));
    }
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut file, &mut bytes).map_err(|e| format!("cannot read {arg}: {e}"))?;
    if std::str::from_utf8(&bytes).is_err() || bytes.contains(&0) {
        return Err(format!("{arg} is not UTF-8 text --- an editor edits text files only; {viewer}"));
    }
    Ok(())
}

fn refuse(kind: Kind, why: String) {
    events::emit(Event::Notice { text: format!("[ERROR: /{}: {why}]", kind.command()), voice: Voice::Harness,
                                 blank_after: false, separate: false, severity: Severity::Error });
}

/// a viewer's words: whether they start with `--window`, and the path after it
pub fn window_and_path(arg: &str) -> (bool, &str) {
    let arg = arg.trim();
    match arg.split_once(char::is_whitespace) {
        Some((WINDOW_FLAG, path)) => (true, path.trim_start()),
        None if arg == WINDOW_FLAG => (true, ""),
        _ => (false, arg),
    }
}

/// `/file-view [--window] <path>` and `/file-edit <path>`: ask the
/// harness to open the file, and say so
pub fn open(kind: Kind, arg: &str) {
    let (window, arg) = if kind == Kind::Viewer { window_and_path(arg) } else { (false, arg.trim()) };
    if arg.is_empty() {
        events::emit(Event::Notice { text: kind.usage().into(), voice: Voice::Harness, blank_after: false, separate: false,
                                     severity: Severity::Info });
        return;
    }
    if let Some(why) = unavailable(kind) {
        return refuse(kind, why);
    }
    if window && !harness_offers(HARNESS_FEATURE_VIEWER_WINDOW) {
        return refuse(kind, NO_WINDOW.into());
    }
    let checked = resolve(arg, kind)
        .and_then(|(relative, real)| if kind == Kind::Editor { editable(arg, &real).map(|()| relative) } else { Ok(relative) });
    match checked {
        Ok(path) => {
            events::emit(kind.event(path.clone(), window));
            events::emit(Event::Notice { text: format!("{}{path}", kind.opened()), voice: Voice::Harness, blank_after: false,
                                         separate: true, severity: Severity::Info });
        }
        Err(why) => refuse(kind, why),
    }
}

/// the writing tools whose results get the note
const WRITING_TOOLS: [&str; 2] = ["edit-file", "write-file"];

/// a writing tool's result, with `EDITOR_NOTE` added when the file it wrote
/// is open in an editor; any other result as it is
pub fn editor_note(tool: &str, args: &Map<String, Value>, text: String) -> String {
    if !WRITING_TOOLS.contains(&tool.strip_suffix("-unsandboxed").unwrap_or(tool)) {
        return text;
    }
    let open = EDITORS.lock().expect("editors lock").clone();
    if open.is_empty() {
        return text;
    }
    let Ok(path) = given_path(&microprotocol::arg_str(args, "path")).and_then(|p| confined::real_path(&p).map_err(|e| e.to_string()))
    else {
        return text;
    };
    match crate::workdir::under_root(&path) {
        Some(relative) if open.contains(&relative) => format!("{}\n{EDITOR_NOTE}", text.trim_end_matches('\n')),
        _ => text,
    }
}

#[cfg(test)]
mod tests;
