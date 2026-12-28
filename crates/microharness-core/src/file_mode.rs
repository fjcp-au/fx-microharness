//! MICA's file mode (fx-microprotocol's docs/file-sessions.md): an agent with a
//! file attached (fx-agents-arch's `docs/2026-12-02-one-kind-of-agent-design.md`).
//! Every agent is a folder agent; one whose package records a file (`agent.json`'s
//! `about`, a file beside the package) has it in front:
//!
//! - **The attachment** is read from the package at the start
//!   (`attach_from_package`; a switch starts a new MICA); `--file PATH --view
//!   editor|viewer` at the launch sets it for a new agent (maha's start of a
//!   file agent). A
//!   lost agent (its file gone) runs with none
//! - **The tools:** the folder agent's, none taken away (shells, scripts,
//!   network, `unsandboxed`, slash commands), plus the editor's own for an
//!   editor view (`view`: read, edit, select) and the file primitives
//!   (`file-rename`, `file-duplicate`, `file-create`, `file-list`,
//!   `file-search`). In an editor view, `write-file` and `edit-file` on the
//!   attached file become editor edits (`view::write_through`), while an
//!   editor is open (`view::editor_open`)
//! - **The toolbox** is spawned with the session's files (`--file`, every
//!   `--file-made`), and its exec replies carry them as they are now
//!   (`file_mode`), and a move of the file (`file_moved`)
//! - **`about`** in the conversation's `meta.json` is written on start, and
//!   on every move, from either side: the path, the file's ID with its volume,
//!   and its content's hash. A file that is not at its path on start is looked
//!   for by the re-pairing ladder (`pairing`)

pub mod view;

use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

use microprotocol::file_session::{About, FileModeFiles, FileMoved, ToolboxFileMoved, View};
use serde_json::{Map, Value};

use crate::conversation::{self, meta::Meta};
use crate::pairing::{self, Pairing, Rung};
use microharness_events::events::{self, Event, Severity, Voice};

/// the session's file mode: its files (the file, and the ones it made) and its view
struct State {
    files: FileModeFiles,
    view: View,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn state() -> std::sync::MutexGuard<'static, Option<State>> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// `--view`'s value
pub fn parse_view(text: &str) -> Result<View, String> {
    match text {
        "editor" => Ok(View::Editor),
        "viewer" => Ok(View::Viewer),
        _ => Err(format!("argument --view: invalid choice: '{text}' (choose from 'editor', 'viewer')")),
    }
}

/// a `--file` path (or a file tool's): relative to the microspace root,
/// `/`-separated, with no `.` or `..`; an absolute one inside the root, or a
/// leading `$/`, is made relative. Why not otherwise
pub fn relative_path(root: &Path, arg: &str) -> Result<String, String> {
    let given = arg.strip_prefix("$/").unwrap_or(arg);
    let path = Path::new(given);
    let inside = if path.is_absolute() {
        path.strip_prefix(root).map_err(|_| format!("{arg} is outside the microspace ({})", root.display()))?
    } else {
        path
    };
    let mut parts: Vec<String> = Vec::new();
    for component in inside.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
            Component::CurDir => {}
            _ => return Err(format!("{arg}: a file agent's path is a plain path inside the microspace")),
        }
    }
    if parts.is_empty() {
        return Err(format!("{arg} names no file"));
    }
    Ok(parts.join("/"))
}

/// turn file mode on: from `--file` and `--view` (the path already relative), or the package's attachment. No editor
/// counts as open until a view is heard from (`launch` opens it)
pub fn start(path: String, view: View) {
    *state() = Some(State { files: FileModeFiles { file: path, made: Vec::new() }, view });
    view::set_editor_open(false);
}

/// file mode on as the launch's `--file` and `--view` say: the harness that gave `--view editor` opened the editor
pub fn launch(path: String, view: View) {
    start(path, view);
    view::set_editor_open(view == View::Editor);
}

/// file mode off: `/agent-new` makes a folder agent, whatever this one has attached
pub fn stop() {
    *state() = None;
    view::forget_text();
    view::set_editor_open(false);
}

/// the file a package has attached and the view it opens beside (docs/agent-packages.md): `agent.json`'s `about`
/// names a file beside the package, `meta.json`'s `kind` the view (a viewer when it has none). None for a folder
/// agent, a lost one (no such file there), or an agent that is no package
pub fn attachment_of(conversation: &Path) -> Option<(String, View)> {
    let package = microharness_convos::names::package_of(conversation)?;
    let about = microharness_convos::store::read_agent_json(package)?.about?;
    let file = package.parent()?.join(&about);
    if !file.is_file() {
        return None;
    }
    let path = relative_path(&root(), &file.to_string_lossy()).ok()?;
    let meta = std::fs::read_to_string(microprotocol_util::locations::package_meta(package)).unwrap_or_default();
    let kind = microprotocol::packages::ConversationMeta::of_text(&meta).kind;
    Some((path, kind.unwrap_or(View::Viewer)))
}

/// file mode as the agent's package says (`attachment_of`), at the start: on for an attached agent, off for any
/// other. True when the file or view changed (the system prompt's section changes with it)
pub fn attach_from_package(conversation: &Path) -> bool {
    let wanted = attachment_of(conversation);
    let now = state().as_ref().map(|s| (s.files.file.clone(), s.view));
    if wanted == now {
        if let Some(s) = state().as_mut() {
            s.files.made.clear(); // the same file, another agent
        }
        return false;
    }
    match wanted {
        Some((path, view)) => start(path, view),
        None => stop(),
    }
    view::forget_text();
    true
}

/// whether this session is in file mode
pub fn active() -> bool {
    state().is_some()
}

/// the view beside it (None: not in file mode)
pub fn view() -> Option<View> {
    state().as_ref().map(|s| s.view)
}

/// the session's file, relative to the microspace root (None: not in file mode)
pub fn file() -> Option<String> {
    state().as_ref().map(|s| s.files.file.clone())
}

/// the line that names the session's file on a message, `[file: $/docs/notes.md]` (None: not in
/// file mode). The prompt names no path (the file can move), so every message names it, whether or
/// not the human's editor sends its context
pub fn context_line() -> Option<String> {
    file().map(|path| format!("[file: $/{path}]"))
}

/// the session's files, for the toolbox's spawn (None: not in file mode)
pub fn files() -> Option<FileModeFiles> {
    state().as_ref().map(|s| s.files.clone())
}

/// the toolbox's spawn arguments in file mode (`--file`, every
/// `--file-made`); none outside it
pub fn toolbox_args() -> Vec<String> {
    files().map(|f| microprotocol::file_session::toolbox_file_args(&f)).unwrap_or_default()
}

/// the microspace root
fn root() -> PathBuf {
    PathBuf::from(microprotocol_util::locations::microspace_root())
}

/// the `about` for the session's file now: its path, its identity on disk
/// (with the volume) and its content's hash
pub fn about() -> Option<About> {
    let path = file()?;
    let full = root().join(&path);
    Some(About::File { file_id: pairing::file_id(&full), hash: pairing::hash_file(&full), path, orphaned: false, candidates: Vec::new() })
}

/// write `about` into the conversation's `meta.json` (whatever it held:
/// the harness's flag is the truth), keeping every other field. A file that
/// can't be read just now keeps the identity and hash recorded for it
pub fn write_about(conversation: &Path) {
    let Some(About::File { path, file_id, hash, orphaned, candidates }) = about() else { return };
    let readable = root().join(&path).is_file();
    let _ = Meta::update(conversation, |m| {
        let (kept_id, kept_hash) = match recorded(m) {
            Some(About::File { path: kept, file_id, hash, .. }) if kept == path && !readable => (file_id, hash),
            _ => (None, None),
        };
        let about = About::File { path, file_id: file_id.or(kept_id), hash: hash.or(kept_hash), orphaned, candidates };
        // the package's own keys: the file's identity (its `agent.json` already names the file, from the start)
        if let About::File { file_id: Some(id), .. } = &about {
            if let Ok(value) = serde_json::to_value(id) {
                m.other.insert(microharness_convos::meta::FILE_ID_KEY.into(), value);
            }
        }
        m.about = serde_json::to_value(&about).ok();
    });
}

/// what the conversation's `meta.json` records it is about
fn recorded(meta: &Meta) -> Option<About> {
    meta.about.as_ref().and_then(|v| serde_json::from_value(v.clone()).ok())
}

/// on start, with the lock held: write `about`, after looking for the file if
/// it is not at its path. The ladder (`pairing::ladder`) goes path, file ID,
/// hash; one match is followed as a relink is (`about`, the toolbox's flags
/// and the harness's index all move to it), and none, or several, make the
/// conversation an orphan with the likeliest paths. A file with nothing
/// recorded about it (a new one) is just written
pub fn pair_at_start(conversation: &Path) {
    let Some(path) = file() else { return };
    let (id, hash) = match recorded(&Meta::read(conversation)) {
        Some(About::File { path: kept, file_id, hash, .. }) if kept == path => (file_id, hash),
        _ => (None, None),
    };
    if id.is_none() && hash.is_none() {
        return write_about(conversation);
    }
    let notice = |text: String, severity| events::emit(Event::Notice { text, voice: Voice::Harness, blank_after: false, separate: false, severity });
    match pairing::ladder(&root(), &path, id.as_ref(), hash.as_ref()) {
        Pairing::Path => write_about(conversation),
        Pairing::Moved { to, by } => {
            let how = match by {
                Rung::FileId => "by its file ID",
                Rung::Hash => "by its content",
            };
            follow(&path, &to);
            events::emit(Event::FileMoved { from: path.clone(), to: to.clone() });
            notice(format!("[file found at $/{to} {how}: it was at $/{path}]"), Severity::Info);
        }
        Pairing::Orphaned { candidates } => {
            let about = About::File { path: path.clone(), file_id: id, orphaned: true, hash, candidates };
            let _ = Meta::update(conversation, |m| m.about = serde_json::to_value(&about).ok());
            notice(format!("[WARNING: $/{path} is gone, and nothing in the microspace matches it]"), Severity::Warning);
        }
    }
}

/// the directory that holds a file (`path`, relative to the microspace root), in the working
/// directory's form: `.` for a file at the root
fn home_of(path: &str) -> String {
    let dir = path.rsplit_once('/').map_or(".", |(dir, _)| dir);
    microprotocol_util::workdir::normalise(dir).unwrap_or_else(|| microprotocol_util::workdir::ROOT.into())
}

/// a file session's default home: the directory that holds its file, there or not (None: not in file mode)
pub fn default_home() -> Option<String> {
    Some(home_of(&file()?))
}

/// a file session's home now: the directory that holds its file (None: not in file mode, or no such
/// directory now)
fn home() -> Option<String> {
    let dir = default_home()?;
    microprotocol_util::workdir::resolve(&root(), &dir).is_dir().then_some(dir)
}

/// the file moved from `from` to `to`: work on `to` from now on, and write `about`; the working
/// directory goes with it when it was in the file's old directory (an agent that has `cd`'d
/// elsewhere stays there). `from` is where the file was, as the mover said: the files in `state`
/// may already be the new ones (the toolbox's reply carries them before it says the move)
fn follow(from: &str, to: &str) {
    if let Some(s) = state().as_mut() {
        s.files.file = to.to_string();
    }
    if let Some(new) = home() {
        crate::workdir::follow_home(&home_of(from), &new);
    }
    write_about(&conversation::current_path());
    view::forget_text(); // a new view process starts on the new path
}

/// an exec reply in file mode: the files as they are now (`file_mode`),
/// kept for the next spawn; and a move of the file by the session's own
/// `file-rename` (`file_moved`), which writes `about` and tells the harness
pub fn took_reply(response: &Map<String, Value>) {
    if !active() {
        return;
    }
    if let Some(files) = response.get("file_mode").and_then(|v| serde_json::from_value::<FileModeFiles>(v.clone()).ok()) {
        if let Some(s) = state().as_mut() {
            s.files = files;
        }
    }
    if let Some(moved) = response.get("file_moved").and_then(|v| serde_json::from_value::<FileMoved>(v.clone()).ok()) {
        follow(&moved.from, &moved.to);
        events::emit(Event::FileMoved { from: moved.from, to: moved.to });
    }
}

/// the harness followed the file elsewhere (`file-moved` in): work on `to`,
/// write `about`, and tell a serving toolbox
pub fn moved_by_harness(from: String, to: String) {
    if !active() {
        return;
    }
    follow(&from, &to);
    if crate::cores::toolhost::running() {
        let line = serde_json::to_value(ToolboxFileMoved { from, to }).expect("the control line serialises");
        crate::cores::toolhost::send(&line);
    }
}

/// the model's tool list: the folder agent's, none taken away (`unsandboxed` and the unsandboxed-only tools
/// included). With a file attached the file primitives stay in it and an editor view's own tools are added; with
/// none the file primitives, which only an attached agent has, are left out
pub fn tools(all: Vec<Value>) -> Vec<Value> {
    let name = |t: &Value| t["function"]["name"].as_str().unwrap_or("").to_string();
    let Some(view) = view() else {
        return all.into_iter().filter(|t| !microprotocol_sandbox::scripts::is_file_primitive(&name(t))).collect();
    };
    let mut out = all;
    if view == View::Editor {
        out.extend(view::definitions());
    }
    out
}

/// the system prompt's section in file mode (None outside it). It names no
/// path: the file can move mid-session, and every message's `[file: …]` line
/// (or the `[editor: …]` / `[viewer: …]` line, when the human's editor sends its
/// context) names it. It also says what an `[editor: …]` line's cursor and
/// selection mean: FXMacroscope sends them with every message to a file agent
pub fn prompt_note() -> Option<String> {
    let view = view()?;
    let tools = match view {
        View::Editor => "- **The file is open in an editor beside this transcript**: read it with `editor-read`, change it with \
                         `editor-edit` (against the revision you read; a stale edit is refused with the fresh text, so read it, \
                         then retry), and point the human at a part of it with `editor-select`\n\
                         - `write-file` and `edit-file` on this file go through the editor as well (one undo step each); the \
                         editor holds the text the human sees, and saves it\n\
                         - **When no editor is open** (the human hasn't opened it, or has closed it), the editor tools say \
                         so, and `read-file`, `write-file` and `edit-file` work on the file itself",
        View::Viewer => "- **The file is shown in a viewer beside this transcript**: change it with `write-file` or `edit-file`, \
                         and the view shows it again",
    };
    let positions = match view {
        View::Editor => "in the editor's text at that `rev`, unsaved edits included (what `editor-read` gives)",
        View::Viewer => "in the editor's text at that `rev`, which may hold unsaved edits; `read-file` gives the saved file",
    };
    Some(format!("\nThis agent has a file attached: it is a folder agent, and the file is in front of you and is its focus, \
                  the one named on every message's `[file: …]` line (or its `[editor: …]` or `[viewer: …]` line); \"this file\", \
                  \"this document\" and \"this text\" mean it. Everything a folder agent has is yours: shells, scripts, \
                  the network, `unsandboxed`, the other files; the agent's package sits beside the file and moves with it.\n\n\
                  {tools}\n\
                  - **`[editor: …]` on a message** gives the human's cursor (`cursor at LINE:COLUMN`) or selection (a range, \
                  and the selected text in `«»`) when they sent it; positions are {positions}; \"here\" means the cursor, \
                  \"this\" or \"the selection\" means the selected text, and \"this file\" still means the file\n\
                  - `file-list` lists a folder and `file-search` searches the files for a string or a regex, to find them\n\
                  - `file-rename` renames or moves this file (the conversation follows it), `file-duplicate` copies a file, \
                  `file-create` makes a new one"))
}

/// file mode off --- TESTS ONLY
#[cfg(test)]
pub fn reset_for_tests() {
    stop();
}

#[cfg(test)]
mod tests;
