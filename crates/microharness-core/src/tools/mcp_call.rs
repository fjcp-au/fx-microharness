//! A call to a tool of an MCP server: the banner, the gate, the call through
//! the toolbox, and the result as the model sees it (text, and images as
//! attachments).
//!
//! The gate follows the server's `approval` (config; a space tier may only
//! raise it): a stdio server in the sandbox asks nothing, a host-run or HTTP
//! one asks y/N per call. The server's own hints are shown, never believed.
//! There is no five-minute pass for MCP: the `5` answer opens one for the
//! unsandboxed tools alone.
//!
//! A `save_to` the harness added to the tool's schema is taken out of the
//! arguments and sent beside them, for the toolbox to save the result to a
//! file; the model gets the toolbox's short note instead of the result.

use base64::Engine;
use microprotocol::mcp::{self as mcp_proto, McpContent, McpUp, ToolSource};
use microprotocol_util::mcp_policy::Approval;
use microprotocol_util::pyfmt::dumps_indent_unicode;
use serde_json::{Map, Value};

use super::{declined, gate, Interrupted, ToolOutput, ToolResult};
use crate::mcp;
use microharness_events::events::{self, Attention, Event};

/// one call to `tool` of `server`
pub fn run(server: &str, tool: &str, args: &Map<String, Value>) -> ToolResult {
    let (arguments, save_to) = match mcp::split_save_to(server, tool, args) {
        Ok(split) => split,
        Err(why) => return Ok(format!("error: nothing ran --- {why}").into()),
    };
    events::with_source(Some(ToolSource::Mcp { server: server.into() }), || {
        let per_call = mcp::approval(server) == Approval::PerCall;
        let attention = if per_call { Attention::Stop } else { Attention::Plain };
        events::emit(events::tool_banner("MCP", format!("{server} {tool}"), attention));
        events::emit(Event::Narration { text: format!("calls {tool} of MCP server {server}") });
        if per_call {
            let hints = mcp::hints_text(mcp::annotations(server, tool).as_ref());
            let shown = if args.is_empty() { "(no arguments)".to_string() } else { dumps_indent_unicode(&Value::Object(args.clone()), 2) };
            let detail = if hints.is_empty() { shown } else { format!("{hints}\n{shown}") };
            let (approved, comment) = gate(&format!("MCP server {server}: {tool}"), &detail)?;
            if !approved {
                return Ok(declined("call", &comment).into());
            }
        }
        output_of(mcp::call(server, tool, &arguments, save_to))
    })
}

/// a result as the model sees it
pub fn output_of(up: McpUp) -> ToolResult {
    let McpUp::McpResult { content, is_error, aborted, truncated, saved, .. } = up else {
        return Ok("error: the toolbox answered an MCP call with something else".to_string().into());
    };
    if aborted {
        return Err(Interrupted);
    }
    let mut text = McpContent::text_of(&content);
    let mut names = Vec::new();
    for part in &content {
        match part {
            McpContent::Text { .. } => {}
            McpContent::Image { data, mime_type } => match attach(data, mime_type) {
                Some(name) => names.push(name),
                None => push_line(&mut text, &mcp_proto::dropped_content_note(&format!("an image ({mime_type})"))),
            },
            McpContent::Unknown => push_line(&mut text, &mcp_proto::dropped_content_note("a kind of")),
        }
    }
    if truncated {
        push_line(&mut text, "[the result was cut to the toolbox's cap]");
    }
    if let Some(saved) = &saved {
        crate::audit::note_saved(&saved.path, saved.bytes);
        if text.trim().is_empty() {
            text = mcp::saved_note(saved);
        }
    }
    if text.trim().is_empty() {
        text = if names.is_empty() { "(the tool returned no output)".into() } else { "(the tool returned an image)".into() };
    }
    if is_error {
        text = format!("error: {text}");
    }
    Ok(if names.is_empty() { ToolOutput::Text(text) } else { ToolOutput::Attached { text, names } })
}

fn push_line(text: &mut String, line: &str) {
    if !text.is_empty() {
        text.push('\n');
    }
    text.push_str(line);
}

/// an image the model can be shown, written to the transfer dir (the harness
/// moves it into the conversation's attachments): its file name
fn attach(data: &str, mime: &str) -> Option<String> {
    let ext = match mime {
        "image/png" => "png",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => return None,
    };
    let bytes = base64::engine::general_purpose::STANDARD.decode(data.trim()).ok()?;
    let name = format!("mcp-{}.{ext}", uuid::Uuid::new_v4().simple());
    crate::transfer::write_new(&name, &bytes).ok()?;
    Some(name)
}

#[cfg(test)]
mod tests;
