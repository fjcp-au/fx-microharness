//! The `chrome-…` tools' human side: what the prompt says, the read pass, the session's end.
//! A fake toolbox stands in for the broker's runner; the human is `Ctx::chrome_answers`.

use serde_json::json;

use super::*;
use crate::tools::tests::ctx;
use crate::tools::ToolOutput;

fn args(v: Value) -> Map<String, Value> {
    crate::tools::json_map(v)
}

fn read(host: &str) -> Map<String, Value> {
    args(json!({"host": host}))
}

fn is_declined(out: ToolResult) -> bool {
    crate::tools::is_declined(&out.unwrap().text())
}

#[test]
fn a_url_is_read_for_its_host_the_way_a_browser_reads_it() {
    for (url, host) in [("https://example.com", "example.com"), ("HTTP://Example.COM/Path?q=1#f", "example.com"),
                        ("https://example.com:8443/x", "example.com"), ("https://user:pw@example.com/", "example.com"),
                        ("https://example.com?a=b", "example.com"), ("https://www.example.com/", "www.example.com"),
                        ("https://a-b_c.example.org./", "a-b_c.example.org.")] {
        assert_eq!(url_host(url).as_deref(), Some(host), "{url}");
    }
    for url in ["", "example.com", "ftp://example.com", "file:///etc/passwd", "javascript:alert(1)", "https://", "https:///x",
                "https://exa mple.com/", "https://example.com\n.evil.com/", "https://[::1]/", "https://[::1]:80/",
                "https://example.com:80x/", "https://exämple.com/", "https://%65xample.com/", "https://a@/"] {
        assert_eq!(url_host(url), None, "{url:?}");
    }
    // a backslash ends the authority, as a slash does: the page is example.com's, not evil.com's
    assert_eq!(url_host(r"https://example.com\@evil.com/").as_deref(), Some("example.com"));
    // what comes before the last @ is the user
    assert_eq!(url_host("https://example.com@evil.com/").as_deref(), Some("evil.com"));
    assert_eq!(url_host("https://a@b@evil.com/").as_deref(), Some("evil.com"));
}

#[test]
fn a_stated_host_is_lowercased_and_compared_exactly() {
    assert_eq!(host_name("Example.COM").as_deref(), Some("example.com"));
    for bad in ["", "example.com/", "example.com:443", "https://example.com", "exa mple.com", "*.example.com", "[::1]", "exämple.com", "a%2eb"] {
        assert_eq!(host_name(bad), None, "{bad:?}");
    }
    assert_eq!(stated_host("chrome-read", &args(json!({"host": 7}))), None);
    assert_eq!(stated_host("chrome-read", &args(json!({}))), None);
    assert_eq!(stated_host("chrome-open", &args(json!({"url": "https://Example.com/x"}))).as_deref(), Some("example.com"));
    assert_eq!(stated_host("chrome-tabs", &args(json!({"host": "example.com"}))), None);
}

#[test]
fn the_prompt_says_what_the_call_does_and_on_which_host() {
    let open = summary("chrome-open", &args(json!({"url": "https://example.com/a", "new_tab": true, "purpose": "read the docs"})));
    assert_eq!(open, "open https://example.com/a (host example.com) in a new tab --- purpose: read the docs");
    let sign_in = summary("chrome-open", &args(json!({"url": "https://example.com/", "sign_in": true})));
    assert!(sign_in.contains("WITHOUT debugging") && sign_in.contains("sign in by hand") && sign_in.contains("host example.com"), "{sign_in}");
    assert!(summary("chrome-open", &args(json!({"url": "https://[::1]/"}))).contains("(host not recognised)"));
    assert_eq!(summary("chrome-read", &args(json!({"host": "example.com", "format": "snapshot", "tab": 3}))),
               "read the page on host example.com as snapshot in tab 3");
    assert_eq!(summary("chrome-read", &read("example.com")), "read the page on host example.com as markdown");
    assert_eq!(summary("chrome-screenshot", &args(json!({"host": "example.com", "full_page": true}))),
               "screenshot the full page on host example.com");
    let act = summary("chrome-act", &args(json!({"action": "type", "host": "example.com", "ref": "e12", "element": "textbox \"Name\"", "text": "the user"})));
    assert_eq!(act, "type element \"textbox \\\"Name\\\"\" ref e12 text \"the user\" on host example.com");
    assert_eq!(summary("chrome-tabs", &args(json!({}))), "list the open tabs");
    assert_eq!(summary("chrome-close", &args(json!({}))), "close every tab and quit Chrome");
    assert_eq!(summary("chrome-close", &args(json!({"tab": "t2"}))), "close tab t2");
    assert!(summary("chrome-read", &args(json!({}))).contains("(no host given)"));
}

#[test]
fn a_call_asks_and_goes_to_the_toolbox_unsandboxed_with_its_arguments() {
    let c = ctx();
    c.toolbox_ok("tab t1: https://example.com/ Example");
    c.chrome_answers(&["y"]);
    let out = call("chrome-open", &args(json!({"url": "https://example.com/", "purpose": "docs"}))).unwrap().text();
    assert_eq!(out, "tab t1: https://example.com/ Example");
    let prompts = c.prompts.lock().unwrap().clone();
    assert_eq!(prompts.len(), 1);
    assert_eq!(prompts[0].0, "chrome-open: open https://example.com/ (host example.com) --- purpose: docs");
    assert!(prompts[0].1.contains("\"url\": \"https://example.com/\""), "{}", prompts[0].1);
    let request = c.request();
    assert_eq!((request["tool"].clone(), request["sandboxed"].clone()), (json!("chrome-open"), json!(false)));
    assert_eq!(request["args"], json!({"url": "https://example.com/", "purpose": "docs"}));
    assert_eq!(*c.offered.lock().unwrap(), [None]); // an open is never covered by the read pass: no `r` offered
}

#[test]
fn a_declined_call_never_reaches_the_toolbox_and_carries_the_comment() {
    let c = ctx();
    c.toolbox_ok("never");
    c.chrome_answers(&["no", "", "yes", "x"]);
    for _ in 0..2 {
        assert!(is_declined(call("chrome-open", &args(json!({"url": "https://example.com/"})))));
    }
    assert!(is_declined(call("chrome-tabs", &args(json!({})))));
    assert!(is_declined(call("chrome-tabs", &args(json!({})))));
    assert!(!c.spawned(), "a declined call must not reach the toolbox");
    // and the comment rides the decline
    c.chrome_answers(&["n: not that site"]);
    let out = call("chrome-open", &args(json!({"url": "https://example.com/"}))).unwrap().text();
    assert!(crate::tools::is_declined(&out) && out.ends_with("not that site"), "{out}");
}

#[test]
fn the_answer_five_approves_a_chrome_call_and_opens_no_pass() {
    let c = ctx();
    c.toolbox_ok("tab");
    c.chrome_answers(&["5", "5"]);
    assert_eq!(call("chrome-open", &args(json!({"url": "https://example.com/"}))).unwrap().text(), "tab");
    assert!(!gates::unsandboxed_pass_live());
    // nor a read pass
    assert_eq!(call("chrome-read", &read("example.com")).unwrap().text(), "tab");
    assert!(!gates::unsandboxed_pass_live() && !gates::chrome_read_pass_live(Some("example.com")) && !gates::chrome_read_pass_live(None));
}

#[test]
fn an_open_five_minute_pass_still_asks_for_every_chrome_call() {
    let c = ctx();
    c.toolbox_ok("ok");
    gates::open_unsandboxed_pass();
    assert!(gates::unsandboxed_pass_live());
    c.chrome_answers(&["y", "y", "y", "y", "y", "y"]);
    for (tool, a) in [("chrome-open", json!({"url": "https://example.com/"})), ("chrome-read", json!({"host": "example.com"})),
                      ("chrome-screenshot", json!({"host": "example.com"})), ("chrome-act", json!({"host": "example.com", "action": "scroll"})),
                      ("chrome-tabs", json!({})), ("chrome-close", json!({}))] {
        call(tool, &args(a)).unwrap();
    }
    assert_eq!(c.prompts.lock().unwrap().len(), 6);
}

#[test]
fn the_answer_r_approves_the_read_and_covers_that_host_until_the_session_ends() {
    let c = ctx();
    c.toolbox_ok("page");
    c.chrome_answers(&["r", "y", "y", "y", "y"]);
    // the first read asks, and offers the pass, naming the host (lowercased)
    assert_eq!(call("chrome-read", &read("Example.com")).unwrap().text(), "page");
    assert_eq!(*c.offered.lock().unwrap(), [Some("example.com".to_string())]);
    assert!(gates::chrome_read_pass_live(Some("example.com")));
    // then every read-only call on that host goes ungated, however the host is cased
    assert_eq!(call("chrome-read", &args(json!({"host": "example.com", "format": "snapshot", "offset": 5}))).unwrap().text(), "page");
    assert_eq!(call("chrome-screenshot", &read("EXAMPLE.com")).unwrap().text(), "page");
    assert_eq!(call("chrome-act", &args(json!({"host": "example.com", "action": "scroll"}))).unwrap().text(), "page");
    assert_eq!(call("chrome-tabs", &args(json!({}))).unwrap().text(), "page");
    assert_eq!(c.prompts.lock().unwrap().len(), 1);
    // another host, a subdomain and a parent domain are each their own
    for host in ["other.org", "www.example.com", "com", "example.com.evil.org"] {
        assert_eq!(call("chrome-read", &read(host)).unwrap().text(), "page");
    }
    assert_eq!(c.prompts.lock().unwrap().len(), 5, "{:?}", c.prompt_subjects());
    // the session's end takes the pass
    end_session();
    assert!(!gates::chrome_read_pass_live(Some("example.com")) && !gates::chrome_read_pass_live(None));
}

#[test]
fn the_read_pass_never_covers_an_action_or_a_navigation() {
    let c = ctx();
    c.toolbox_ok("ok");
    gates::grant_chrome_read_pass(Some("example.com"));
    gates::grant_chrome_read_pass(None);
    c.chrome_answers(&["y"; 7]);
    for a in [json!({"action": "click", "ref": "e1"}), json!({"action": "type", "text": "x"}), json!({"action": "key", "text": "Enter"}),
              json!({"action": "select", "text": "x"}), json!({"action": "back"}), json!({"action": 1}), json!({})] {
        let mut a = args(a);
        a.insert("host".into(), json!("example.com"));
        call("chrome-act", &a).unwrap();
    }
    assert_eq!(c.prompts.lock().unwrap().len(), 7);
    assert!(c.offered.lock().unwrap().iter().all(Option::is_none), "{:?}", c.offered.lock().unwrap()); // not even offered `r`
    // a navigation (an open, even to the granted host) and a close ask, and offer none
    c.prompts.lock().unwrap().clear();
    c.chrome_answers(&["y", "y"]);
    call("chrome-open", &args(json!({"url": "https://example.com/"}))).unwrap();
    call("chrome-close", &args(json!({"tab": "t1"}))).unwrap();
    assert_eq!(c.prompts.lock().unwrap().len(), 2);
}

#[test]
fn a_read_with_no_usable_host_is_never_covered_and_never_offered_the_pass() {
    let c = ctx();
    c.toolbox_ok("page");
    gates::grant_chrome_read_pass(Some("example.com"));
    c.chrome_answers(&["r", "y", "y", "y", "y"]);
    for a in [json!({}), json!({"host": ""}), json!({"host": 5}), json!({"host": "example.com:443"}), json!({"host": "https://example.com"})] {
        // an `r` is no more than a decline where it was not offered
        let out = call("chrome-read", &args(a)).unwrap().text();
        assert!(crate::tools::is_declined(&out) || out == "page", "{out}");
    }
    assert_eq!(c.prompts.lock().unwrap().len(), 5);
    assert!(c.offered.lock().unwrap().iter().all(Option::is_none));
    assert!(!gates::chrome_read_pass_live(Some("example.com:443")));
}

#[test]
fn an_r_where_the_pass_is_not_offered_is_a_decline() {
    let c = ctx();
    c.toolbox_ok("never");
    c.chrome_answers(&["r"]);
    assert!(is_declined(call("chrome-open", &args(json!({"url": "https://example.com/"})))));
    assert!(!c.spawned());
    assert!(!gates::chrome_read_pass_live(Some("example.com")) && !gates::chrome_read_pass_live(None));
}

#[test]
fn the_tabs_list_is_covered_only_once_a_read_pass_was_granted_for_the_session() {
    let c = ctx();
    c.toolbox_ok("tabs");
    c.chrome_answers(&["r", "y"]);
    // `r` at the tabs prompt itself grants the tabs list alone, not any host
    assert_eq!(call("chrome-tabs", &args(json!({}))).unwrap().text(), "tabs");
    assert_eq!(*c.offered.lock().unwrap(), [Some(String::new())]); // offered with no host to name
    assert_eq!(call("chrome-tabs", &args(json!({}))).unwrap().text(), "tabs");
    assert_eq!(c.prompts.lock().unwrap().len(), 1);
    assert!(!gates::chrome_read_pass_live(Some("example.com")));
    assert_eq!(call("chrome-read", &read("example.com")).unwrap().text(), "tabs");
    assert_eq!(c.prompts.lock().unwrap().len(), 2);
}

#[test]
fn closing_ends_the_read_pass_but_a_decline_does_not() {
    let c = ctx();
    c.toolbox_ok("closed");
    gates::grant_chrome_read_pass(Some("example.com"));
    c.chrome_answers(&["n", "y"]);
    assert!(is_declined(call("chrome-close", &args(json!({})))));
    assert!(gates::chrome_read_pass_live(Some("example.com")));
    call("chrome-close", &args(json!({}))).unwrap();
    assert!(!gates::chrome_read_pass_live(Some("example.com")));
}

#[test]
fn a_screenshot_comes_back_as_an_attachment() {
    let c = ctx();
    c.toolbox(&json!({"ok": true, "result": "screenshot of example.com", "attachments": ["shot-1.png"]}).to_string(), "", 0);
    c.chrome_answers(&["y"]);
    let out = call("chrome-screenshot", &read("example.com")).unwrap();
    assert_eq!(out, ToolOutput::Attached { text: "screenshot of example.com".into(), names: vec!["shot-1.png".into()] });
}

#[test]
fn the_session_end_stops_the_broker_only_when_a_call_reached_it() {
    let c = ctx();
    c.toolbox_ok("ok");
    USED.store(false, Ordering::SeqCst);
    end_session();
    assert!(!c.spawned(), "no chrome call this session: nothing to stop");
    c.chrome_answers(&["y"]);
    call("chrome-tabs", &args(json!({}))).unwrap();
    assert!(USED.load(Ordering::SeqCst));
    end_session();
    assert_eq!(c.argv(), ["--chrome-broker", "--stop"]);
    assert!(!USED.load(Ordering::SeqCst));
    // a second end has nothing more to stop
    let argv = c.env.root.join("fake-toolbox").join("argv");
    std::fs::remove_file(&argv).unwrap();
    end_session();
    assert!(!argv.exists());
}

#[test]
fn a_declined_call_does_not_count_as_a_chrome_session() {
    let c = ctx();
    c.toolbox_ok("ok");
    USED.store(false, Ordering::SeqCst);
    c.chrome_answers(&["n"]);
    assert!(is_declined(call("chrome-tabs", &args(json!({})))));
    end_session();
    assert!(!c.spawned());
}

#[test]
fn the_read_pass_hint_names_the_host() {
    let hint = read_pass_hint("chrome-read", Some("example.com"));
    assert!(hint.contains("r to approve") && hint.contains("example.com") && hint.contains("until this agent's session ends") && hint.contains("chrome-close"), "{hint}");
    // at the tabs prompt `r` grants the tabs list alone, and the hint says so
    let tabs = read_pass_hint("chrome-tabs", None);
    assert!(tabs.contains("answer r to list the tabs") && !tabs.contains("read, screenshot"), "{tabs}");
}
