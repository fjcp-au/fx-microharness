//! the JSONL loopback's tests: the wire schema round-trips every event
//! variant, unknown types are skipped not fatal, and a full loopback run
//! (pin `Jsonl`, shim on a thread, gate answers fed by a script) draws the
//! same bytes as driving the console directly.

use microprotocol::entry::{Body, Entry};
use microprotocol::ui_events::Event as WireEvent;

use microharness_events::events::Activity;
use microharness_events::events::{self, Attention, Event, OutputStream, Severity, Voice};
use microprotocol_testkit::serial;
use serde_json::json;

// --- the wire schema ------------------------------------------------------------------------

#[test]
fn every_event_variant_round_trips_through_one_json_line() {
    let _g = serial();
    let samples = vec![
        Event::Answer { text: "the answer\n\n| a | b |\n|---|---|\n| 1 | 2 |".into() },
        Event::AnswerDelta { text: "the ans".into() },
        Event::History { entry: Entry::new(&Body::User { text: "earlier".into() }, "2026-10-31T09:00:00+11:00").with_seq(1) },
        Event::HistoryDone { omitted: 3 },
        Event::ConversationDivider { id: "fancy-name".into(), fresh: false },
        Event::ConversationDivider { id: "2026-10-31-090000".into(), fresh: true },
        Event::Notice { text: "[WARNING: careful]".into(), voice: Voice::Harness, blank_after: true, separate: true, severity: Severity::Warning, },
        Event::Notice { text: "[interrupted]".into(), voice: Voice::Plain, blank_after: false, separate: false, severity: Severity::Info, },
        Event::Notice { text: "[core: gone]".into(), voice: Voice::Harness, blank_after: false, separate: true, severity: Severity::Error, },
        Event::ThinkingDot,
        Event::ThinkingDelta { text: "weighing the options".into() },
        Event::ToolBanner { name: "RUN SHELL".into(), args: "echo one\necho two".into(), attention: Attention::Stop,
                            tool: "run-shell-unsandboxed".into(), arguments: Some(json!({"command": "echo one\necho two", "timeout": 60})), call: "toolu_01".into(), source: None,
                            sandboxed: Some(false) },
        Event::ToolBanner { name: "READ FILE".into(), args: "README.md".into(), attention: Attention::Plain, tool: String::new(), arguments: None,
                            call: String::new(), source: None, sandboxed: None },
        Event::ToolBanner { name: "RUN SAFE SCRIPT".into(), args: "greet".into(), attention: Attention::Warn,
                            tool: "run-safe-script".into(), arguments: Some(json!({"name": "greet"})), call: "mica-3".into(), source: None,
                            sandboxed: Some(false) },
        Event::ToolOutput { call: "toolu_01".into(), stream: OutputStream::Stdout, text: "one\r".into(), dropped: None, tail: false },
        Event::ToolOutput { call: "toolu_01".into(), stream: OutputStream::Stderr, text: "two\n".into(), dropped: Some(8192), tail: true },
        Event::ToolResult { tool: "run-shell".into(), ok: false, summary: "exit code 1".into(), call: "toolu_01".into(),
                            output: "exit code 1\nboom\n".into(), output_bytes: None, show: None },
        Event::ToolResult { tool: "run-shell".into(), ok: true, summary: "exit code 0".into(), call: String::new(),
                            output: "a\n[... 9 bytes left out ...]\nz".into(), output_bytes: Some(11), show: None },
        Event::Progress { text: "Compacting... ".into() },
        Event::ProgressDone { text: "done.".into(), blank_after: false },
        Event::ProgressDone { text: "failed.".into(), blank_after: true },
        Event::ActivityEvent { text: "warning: two scripts named greet".into() },
        Event::Narration { text: "runs: cargo test".into() },
        Event::Title { activity: Activity::Working, step: None },
        Event::Title { activity: Activity::Working, step: Some("compacting".into()) },
        Event::Title { activity: Activity::Approval, step: None },
        Event::BlankLine,
        Event::ConversationChanged { id: "mon".into(), stamp: "2026-07-19-101010+1000".into() },
        Event::ProviderChanged { name: "anthropic-opus".into(), usage_limits: Some(false), tier: Some("large".into()), account: None,
                              emergency: false, emergency_provider: None, display_name: Some("Anthropic API".into()),
                              model: Some("claude-opus-5-5".into()) },
        Event::ApprovalDeclined { command: "run-shell-unsandboxed: ls".into() },
    ];
    for event in samples {
        let line = events::to_wire_line(&event);
        assert!(!line.contains('\n'), "one line per event: {line:?}");
        let parsed: WireEvent = serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line}"));
        assert_ne!(parsed, WireEvent::Unknown, "a known type: {line}");
        assert_eq!(serde_json::to_string(&parsed).unwrap(), line, "round trip");
    }
}

#[test]
fn the_wire_names_are_the_schema() {
    let _g = serial();
    let line = events::to_wire_line(&Event::ToolBanner {
        name: "RUN SHELL".into(),
        args: "ls".into(),
        attention: Attention::Stop,
        tool: String::new(),
        arguments: None,
        call: String::new(),
        source: None,
        sandboxed: None,
    });
    assert!(line.contains(r#""type":"tool-banner""#), "{line}");
    assert!(!line.contains(r#""call""#), "no id outside a call: {line}");
    assert!(line.contains(r#""attention":"stop""#), "{line}");
    let line = events::to_wire_line(&Event::ToolOutput { call: "c1".into(), stream: OutputStream::Stderr, text: "x".into(), dropped: None, tail: false });
    assert_eq!(line, r#"{"type":"tool-output","call":"c1","stream":"stderr","text":"x"}"#);
    let line = events::to_wire_line(&Event::Notice { text: "x".into(), voice: Voice::Harness, blank_after: false, separate: true, severity: Severity::Info, });
    assert!(line.contains(r#""type":"notice""#) && line.contains(r#""voice":"harness""#), "{line}");
}

#[test]
fn an_unknown_type_is_skipped_not_fatal() {
    let _g = serial();
    let parsed: Result<WireEvent, _> = serde_json::from_str(r#"{"type": "future-thing", "x": 1}"#);
    assert!(matches!(parsed, Ok(WireEvent::Unknown)), "{parsed:?}");
    // the SKIP rule cuts both ways on the wire: an unknown event type parses
    // as Unknown (drawn as skipped by the client), never fatal --- and the
    // jsonl_mode reader (the shim's successor) handles garbage the same way
    // (ui/jsonl_mode/tests.rs drives the full loopback against a client)
}

#[test]
fn a_banner_carries_the_model_call_being_served() {
    let _g = serial();
    let args = json!({"path": "a.txt", "offset": 1}).as_object().unwrap().clone();
    let inside = events::with_call("toolu_9", "read-file", &args, true, || events::tool_banner("READ FILE", "a.txt", Attention::Plain));
    assert_eq!(inside, Event::ToolBanner {
        name: "READ FILE".into(), args: "a.txt".into(), attention: Attention::Plain,
        tool: "read-file".into(), arguments: Some(json!({"path": "a.txt", "offset": 1})), call: "toolu_9".into(), source: None,
        sandboxed: Some(true),
    });
    let line = events::to_wire_line(&inside);
    assert!(line.contains(r#""tool":"read-file","arguments":{"path":"a.txt","offset":1},"call":"toolu_9""#), "{line}");
    assert!(line.contains(r#""sandboxed":true"#), "{line}");
    // a call on the host says so
    let host = events::with_call("toolu_8", "fetch-url", &args, false, || events::tool_banner("FETCH", "u", Attention::Stop));
    assert!(events::to_wire_line(&host).contains(r#""sandboxed":false"#), "{host:?}");
    // outside a call (the context is cleared): the wire omits all four fields
    assert_eq!(events::current_call(), "");
    let outside = events::to_wire_line(&events::tool_banner("ASK", "q", Attention::Plain));
    assert!(!outside.contains(r#""tool""#) && !outside.contains(r#""arguments""#) && !outside.contains(r#""call""#)
            && !outside.contains(r#""sandboxed""#), "{outside}");
}

#[test]
fn a_captured_answer_is_the_whole_answer_not_its_deltas() {
    let _g = serial();
    let ((), out) = events::intercept(|| {
        events::emit(Event::AnswerDelta { text: "Do".into() });
        events::emit(Event::AnswerDelta { text: "ne.".into() });
        events::emit(Event::Answer { text: "Done.".into() });
    });
    assert_eq!(out, "Done.\n");
}

#[test]
fn thinking_goes_to_the_client_and_never_into_a_captured_result() {
    let _g = serial();
    assert_eq!(events::to_wire_line(&Event::ThinkingDelta { text: "hm".into() }), r#"{"type":"thinking-delta","text":"hm"}"#);
    let ((), out) = events::intercept(|| {
        events::emit(Event::ThinkingDelta { text: "hm".into() });
        events::emit(Event::Answer { text: "Done.".into() });
    });
    assert_eq!(out, "Done.\n");
}

#[test]
fn a_pause_reply_is_a_pause_and_a_line_keeps_its_origin() {
    use crate::ui::{gates, jsonl::prompted_from_wire};
    use microprotocol::ui_events::GateReply;
    let _g = serial();
    assert!(matches!(prompted_from_wire(GateReply::Pause), Ok(gates::Prompted::Pause)));
    assert!(matches!(prompted_from_wire(GateReply::Unpause), Ok(gates::Prompted::Unpause)));
    let line = GateReply::Line { text: "check mail".into(), editor_context: None, shell: None, origin: Some("mail".into()),
                                 reminder: None, by: None, mail_ids: Vec::new() };
    assert!(matches!(prompted_from_wire(line), Ok(gates::Prompted::Line(t)) if t == "check mail"));
    assert_eq!(gates::take_origin().as_deref(), Some("mail"));
    assert_eq!(gates::take_origin(), None, "taken once");
}

#[test]
fn a_mail_nudge_s_ids_wait_for_its_turn_and_no_other_line_leaves_any() {
    use crate::ui::jsonl::prompted_from_wire;
    use microprotocol::ui_events::GateReply;
    let _g = serial();
    let line = |origin: Option<&str>, ids: &[&str]| GateReply::Line { text: "check your macromail".into(), editor_context: None, shell: None,
                                                                      origin: origin.map(str::to_string), reminder: None, by: None,
                                                                      mail_ids: ids.iter().map(|s| s.to_string()).collect() };
    let _ = prompted_from_wire(line(Some("mail"), &["m1", "m2"]));
    assert_eq!(crate::mail_prompt::take(), ["m1", "m2"]);
    let _ = prompted_from_wire(line(Some("mail"), &["m1"]));
    let _ = prompted_from_wire(line(None, &["m9"])); // ids on a line that is not a nudge are not read
    assert!(crate::mail_prompt::take().is_empty(), "the next line replaces them");
}

#[test]
fn a_line_another_agent_sent_keeps_its_sender_until_the_next_line() {
    use crate::ui::jsonl::prompted_from_wire;
    use microprotocol::ui_events::GateReply;
    let _g = serial();
    let line = |by: Option<&str>| GateReply::Line { text: "/model opus".into(), editor_context: None, shell: None,
                                                    origin: Some("harness".into()), reminder: None, by: by.map(str::to_string),
                                                    mail_ids: Vec::new() };
    let _ = prompted_from_wire(line(Some("miha/2026-12-06-000510+0800")));
    let _ = prompted_from_wire(line(None));
    assert_eq!(crate::agent_command::take_by(), None, "the next line replaces it");
    let _ = prompted_from_wire(line(Some("miha/2026-12-06-000510+0800")));
    assert_eq!(crate::agent_command::take_by().as_deref(), Some("miha/2026-12-06-000510+0800"));
}

#[test]
fn provider_changed_carries_whether_the_provider_reports_usage() {
    let line = events::to_wire_line(&Event::ProviderChanged { name: "claude-code-opus".into(), usage_limits: Some(true), tier: None, account: None,
                                                                  emergency: false, emergency_provider: None,
                                                                  display_name: None, model: None });
    assert!(line.contains("\"usage_limits\":true"), "{line}");
    assert!(!line.contains("tier"), "{line}");
    let line = events::to_wire_line(&Event::ProviderChanged { name: "x".into(), usage_limits: None, tier: None, account: None,
                                                      emergency: false, emergency_provider: None, display_name: None,
                                                      model: None });
    assert!(!line.contains("usage_limits"), "{line}");
}

#[test]
fn provider_changed_carries_the_tier_the_model_came_from() {
    let line = events::to_wire_line(&Event::ProviderChanged { name: "claude-code/opus".into(), usage_limits: Some(true),
                                                              tier: Some("large".into()), account: None,
                                                              emergency: false, emergency_provider: None,
                                                              display_name: None, model: None });
    assert!(line.contains("\"tier\":\"large\""), "{line}");
}

#[test]
fn provider_changed_carries_the_display_name_and_the_model_and_leaves_them_out_when_unknown() {
    let line = events::to_wire_line(&Event::ProviderChanged { name: "z-ai-glm-flashx".into(), usage_limits: Some(false), tier: None,
                                                              account: None, emergency: false, emergency_provider: None,
                                                              display_name: Some("Z.ai".into()),
                                                              model: Some("glm-5.3-flashx".into()) });
    assert!(line.contains("\"display_name\":\"Z.ai\""), "{line}");
    assert!(line.contains("\"model\":\"glm-5.3-flashx\""), "{line}");
    let line = events::to_wire_line(&Event::ProviderChanged { name: "x".into(), usage_limits: None, tier: None, account: None,
                                                      emergency: false, emergency_provider: None, display_name: None,
                                                      model: None });
    assert!(!line.contains("display_name") && !line.contains("model"), "{line}");
}
