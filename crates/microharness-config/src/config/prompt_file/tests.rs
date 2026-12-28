use super::*;

#[test]
fn the_shipped_file_round_trips_as_current() {
    let file = shipped_file();
    let first = file.lines().next().unwrap();
    assert!(first.starts_with(&format!("<!-- fx-microharness {} shipped system prompt, sha256 ", crate::VERSION)), "{first}");
    assert!(first.ends_with(" --- do not edit: put changes in SYSTEM-PROMPT.local.md -->"), "{first}");
    assert_eq!(check(Some(&file)), (State::Current, SHIPPED.to_string()));
    assert_eq!(check(None), (State::Missing, SHIPPED.to_string()));
    // another release's header over the same body is this release's text
    let other = format!("{}\n{SHIPPED}", header("1.0.0", SHIPPED));
    assert_eq!(check(Some(&other)).0, State::Current);
    // any unedited shipped file is current, whatever its body: microskills ships it (041502)
    let older = format!("{}\nan older prompt\n", header("1.0.0", "an older prompt\n"));
    assert_eq!(check(Some(&older)), (State::Current, "an older prompt\n".to_string()));
}

#[test]
fn edited_and_headerless_files_are_told_apart_and_used_as_they_are() {
    let edited = shipped_file().replacen("## Your harness", "## My harness", 1);
    let (state, body) = check(Some(&edited));
    assert_eq!(state, State::Edited);
    assert!(body.contains("## My harness") && !body.starts_with("<!--"));
    assert_eq!(check(Some("my own prompt\n")), (State::Edited, "my own prompt\n".to_string()));
    // a header that isn't one (an upper-case hash) is no header
    let bad = shipped_file().replacen("sha256 ", "sha256 X", 1);
    assert_eq!(check(Some(&bad)).0, State::Edited);
}

#[test]
fn each_state_but_current_warns_naming_the_file() {
    assert_eq!(warning(&State::Current), None);
    let file = path().display().to_string();
    for (state, words) in [(State::Missing, "is missing: this agent runs on the system prompt built into"),
                           (State::Edited, "differs from the shipped system prompt")] {
        let w = warning(&state).unwrap();
        assert!(w.starts_with(&file) && w.contains(words), "{w}");
    }
    assert!(warning(&State::Edited).unwrap().contains("SYSTEM-PROMPT.local.md"));
}

#[test]
fn the_shipped_prompt_names_agents_and_none_of_the_old_conversation_names() {
    for old in ["MICA_CONVERSATION", "convos/", "-convo", "/convo"] {
        assert!(!SHIPPED.contains(old), "the shipped prompt still says {old}");
    }
    for new in ["MICA_AGENT", "agents/", "/agents"] {
        assert!(SHIPPED.contains(new), "the shipped prompt does not say {new}");
    }
    assert!(SHIPPED.contains("- **Agent:** a conversation and what runs it"), "the Terms section defines the agent");
}

// 041502: microskills ships the prompt, and `--init` skips a link, so no warning sends anyone to `--init user --force`
#[test]
fn the_warnings_say_to_run_a_microskills_install_and_never_init_user() {
    let lkg = std::path::Path::new("/home/x/.local/share/fx-agents/last-known-good");
    for state in [State::Missing, State::Edited] {
        for root in [Some(lkg), None] {
            let w = warning_in(&state, root).unwrap();
            assert!(w.contains("run a microskills install") && !w.contains("--init"), "{w}");
        }
    }
}
