//! The JSONL front end's wire shapes (tests/jsonl_mode.rs drives whole
//! sessions through the real binary).

use microprotocol::ui_events::GateRequest as WireRequest;

#[test]
fn the_prompt_request_parses_back() {
    let request: WireRequest = serde_json::from_str(
        r#"{"type": "prompt", "percent": 0, "provider": "p", "conversation": "c", "cache_expires_at": null}"#,
    )
    .expect("prompt request");
    assert!(matches!(request, WireRequest::Prompt { .. }));
}

#[test]
fn a_place_line_parses_and_a_bad_one_is_skipped() {
    let line = r#"{"type":"place","place":{"lat":-12.34567,"lon":123.45678,"accuracy_m":12,"time_zone":"Australia/Perth","at":"2026-11-27T22:41:00+08:00","source":"iphone"}}"#;
    assert!(matches!(super::parse_inbound(line), super::Inbound::Request(microprotocol::ui_events::Request::Place { place: Some(_), why: None })));
    let gone = r#"{"type":"place","place":null,"why":"stale"}"#;
    assert!(matches!(super::parse_inbound(gone), super::Inbound::Request(microprotocol::ui_events::Request::Place { place: None, .. })));
    // a place that does not parse is skipped, and is a place line whose text never goes to stderr
    let bad = r#"{"type":"place","place":{"lat":"north"}}"#;
    assert!(matches!(super::parse_inbound(bad), super::Inbound::Skipped));
    assert!(super::is_place_line(bad));
    assert!(super::is_place_line(r#"{"type":"place","place":{"lat":-12.3"#), "a cut line");
    assert!(!super::is_place_line(r#"{"type":"nonsense"}"#));
}

#[test]
fn only_the_json_interrupt_interrupts() {
    assert!(matches!(super::parse_inbound(r#"{"type": "interrupt"}"#), super::Inbound::Interrupt));
    assert!(matches!(super::parse_inbound("interrupt"), super::Inbound::Skipped)); // the bare word is retired
}

#[test]
fn a_tool_answer_is_kept_whole_for_the_command_waiting() {
    // mitp has no type for it: it must not be skipped as an unknown request
    let line = r#"{"type":"tool-answer","req":"r1","line":"pause","ok":true,"detail":"d","result":{"paused":["a/b"]}}"#;
    match super::parse_inbound(line) {
        super::Inbound::ToolAnswer(answer) => assert_eq!(answer, serde_json::from_str::<serde_json::Value>(line).unwrap()),
        _ => panic!("not a tool answer"),
    }
}

#[test]
fn the_hello_offers_agent_shells_only_when_the_toolbox_takes_the_link() {
    let feature = microprotocol::ui_events::HELLO_FEATURE_AGENT_SHELLS;
    assert!(super::hello_features(true).iter().any(|f| f == feature));
    let without = super::hello_features(false);
    assert!(!without.iter().any(|f| f == feature));
    // the rest is the same either way
    assert_eq!(super::hello_features(true).len(), without.len() + 1);
}

#[test]
fn the_hello_names_mail_in_prompt_so_maha_sends_the_ids() {
    for agent_shells in [true, false] {
        assert!(super::hello_features(agent_shells).iter().any(|f| f == "mail-in-prompt"));
    }
}

#[test]
fn the_hello_names_prepare_cold_so_maha_asks_before_an_install() {
    for agent_shells in [true, false] {
        assert!(super::hello_features(agent_shells).iter().any(|f| f == microprotocol::cold::HELLO_FEATURE_PREPARE_COLD));
    }
}

#[test]
fn the_hello_names_none_of_the_harness_s_own_shells_features() {
    use microprotocol::ui_events::{HELLO_FEATURE_SHELLS_RESUMED, HELLO_FEATURE_SHELL_SANDBOXED};
    for agent_shells in [true, false] {
        let features = super::hello_features(agent_shells);
        for old in [HELLO_FEATURE_SHELL_SANDBOXED, HELLO_FEATURE_SHELLS_RESUMED] {
            assert!(!features.iter().any(|f| f == old), "{old}: {features:?}");
        }
    }
}
