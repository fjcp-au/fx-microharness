//! The human's editor (or viewer) on their message: a front end's `line`
//! may carry what the focused editor shows (`editor_context`, fx-microprotocol
//! 1.93.0, its `docs/editor-context.md`), so "this file" and "this text" mean
//! something. It is held from the gate until the message is built, then
//! written into it as lines before `[cwd: …]`: the core wire is unchanged,
//! and the record keeps what the model saw (fx-agents-arch
//! `docs/editor-context-design.md`).

use std::sync::Mutex;

use microprotocol::ui_events::{ContextKind, EditorContext, TextSelection};

/// the last prompt line's context, until the next message takes it
static PENDING: Mutex<Option<EditorContext>> = Mutex::new(None);

/// what the last prompt line carried (None for none): every line replaces
/// it, so a context never outlives the line it came with by more than the
/// message that line makes. The cap is applied again here
pub fn arrived(context: Option<EditorContext>) {
    *PENDING.lock().unwrap_or_else(|e| e.into_inner()) = context.map(EditorContext::capped);
}

/// the pending context's lines, taken (None when there is none)
pub fn take_lines() -> Option<String> {
    PENDING.lock().unwrap_or_else(|e| e.into_inner()).take().map(|c| lines(&c))
}

/// a path as the agent reads it: relative to the microspace root as `$/…`,
/// an absolute one as it is; on one line
fn shown(path: &str) -> String {
    let path = path.replace(['\n', '\r'], " ");
    if path.starts_with('/') {
        path
    } else {
        format!("$/{}", path.trim_start_matches("./"))
    }
}

/// `lines 42–48 (42:5–48:20)`, or `line 42 (42:5–42:20)` within one line
fn range(s: &TextSelection) -> String {
    let lines = if s.from.line == s.to.line { format!("line {}", s.from.line) } else { format!("lines {}–{}", s.from.line, s.to.line) };
    format!("{lines} ({}:{}–{}:{})", s.from.line, s.from.column, s.to.line, s.to.column)
}

/// the context as the agent sees it: `[editor: …]` or `[viewer: …]`, then
/// `[also open: …]` when other editors are open
pub fn lines(c: &EditorContext) -> String {
    // the file's revision, when the editor knows it (a file session's, always)
    let path = match c.rev {
        Some(rev) if c.kind == ContextKind::Editor => format!("{}, rev {rev}", shown(&c.path)),
        _ => shown(&c.path),
    };
    let mut out = match (c.kind, &c.selection, &c.cursor) {
        (ContextKind::Viewer, _, _) => format!("[viewer: {path}]"),
        (ContextKind::Editor, Some(s), _) => match (&c.text, c.truncated_lines) {
            (Some(text), _) => format!("[editor: {path}, {} selected:\n«{text}»]", range(s)),
            (None, Some(n)) => format!("[editor: {path}, {} selected (text not included: {n} lines)]", range(s)),
            (None, None) => format!("[editor: {path}, {} selected]", range(s)),
        },
        (ContextKind::Editor, None, Some(at)) => format!("[editor: {path}, cursor at {}:{}]", at.line, at.column),
        (ContextKind::Editor, None, None) => format!("[editor: {path}]"),
    };
    if !c.also_open.is_empty() {
        let open: Vec<String> = c.also_open.iter().map(|p| shown(p)).collect();
        out.push_str(&format!("\n[also open: {}]", open.join(", ")));
    }
    out
}

#[cfg(test)]
mod tests;
