use super::*;

use std::ffi::OsStr;
use std::path::PathBuf;

fn provider(api_url: &str) -> ApiProvider {
    ApiProvider {
        name: "p".into(), protocol: "openai-chat-completions".into(), auth: "bearer".into(), api_url: api_url.into(),
        model: "m".into(), api_key: None, anthropic_max_tokens: None, openai_service_tier: None, headers: Vec::new(),
        fireworks_session_affinity: false, anthropic_effort: None, anthropic_thinking: None, openai_reasoning_effort: None,
        anthropic_cache_ttl: None,
    }
}

#[test]
fn a_providers_endpoint_is_its_api_urls_host_and_port() {
    assert_eq!(provider_endpoint(&provider("https://API.example.com/v1/chat")), Ok(("api.example.com".into(), 443)));
    assert_eq!(provider_endpoint(&provider("http://127.0.0.1:8080/openai")), Ok(("127.0.0.1".into(), 8080)));
}

#[test]
fn a_provider_url_without_a_host_is_refused() {
    for url in ["not a url", "https:///v1"] {
        assert_eq!(provider_endpoint(&provider(url)).unwrap_err(), format!("the p provider's api-url has no host: {url}"));
    }
}

const SOCKET_URL: &str = "http+unix://%2Ftmp%2Ffm-1-0.sock/openai";

#[test]
fn a_socket_url_is_a_unix_endpoint_and_a_host_url_is_not() {
    for url in [SOCKET_URL, "HTTP+UNIX://%2Ftmp%2Fx.sock/openai", "  http+unix://%2Ftmp%2Fx.sock/a"] {
        assert!(is_unix_endpoint(&provider(url)), "{url}");
    }
    for url in ["http://127.0.0.1:8080/openai", "https://api.example.com/v1", "http+unixx://x/y", "http+unix:/x", ""] {
        assert!(!is_unix_endpoint(&provider(url)), "{url}");
    }
}

/// the sandbox rule the proxy would derive and the endpoint the quiet host would follow both read a host out of
/// the URL: a socket URL has none, so neither may be asked
#[test]
fn a_socket_url_has_no_host_rule_for_the_proxy() {
    assert!(microprotocol_sandbox::policy::provider_host_rule(SOCKET_URL).is_err());
}

#[test]
fn a_build_without_the_feature_refuses_a_socket_provider_and_says_why() {
    let err = unix_command(Path::new("/x/fx-microloop"), &provider(SOCKET_URL), false).unwrap_err();
    assert_eq!(err, format!("the p provider's api-url names a Unix socket, which this build does not use: that is a test facility, \
                             built in with the `unix-endpoint` feature and off in releases: {SOCKET_URL}"));
}

#[test]
fn a_build_with_the_feature_runs_the_core_uncaged_and_clear_of_every_proxy_variable() {
    let cmd = unix_command(Path::new("/x/fx-microloop"), &provider(SOCKET_URL), true).unwrap();
    assert_eq!(cmd.get_program(), OsStr::new("/x/fx-microloop"));
    assert_eq!(cmd.get_args().count(), 0);
    let mut expected: Vec<(String, Option<String>)> = PROXY_VARS.iter().chain(&BYPASS_VARS).map(|v| (v.to_string(), None)).collect();
    let mut got = envs(&cmd);
    expected.sort();
    got.sort();
    assert_eq!(got, expected);
}

#[test]
fn the_entry_point_follows_the_feature() {
    let result = unix_endpoint_command(Path::new("/x/fx-microloop"), &provider(SOCKET_URL));
    assert_eq!(result.is_ok(), cfg!(feature = "unix-endpoint"));
}

/// HOME and XDG_STATE_HOME pointed into a temp dir, restored on drop
struct Homes {
    _lock: std::sync::MutexGuard<'static, ()>,
    dir: tempfile::TempDir,
    saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

impl Homes {
    fn new() -> Homes {
        let lock = microprotocol_testkit::serial();
        let dir = tempfile::tempdir().unwrap();
        let saved = ["HOME", "XDG_STATE_HOME", UNCAGED_FOR_TESTS].iter().map(|k| (*k, std::env::var_os(k))).collect();
        let root = dir.path().canonicalize().unwrap();
        for sub in ["home", "bin", "run", "convo/attachments", "logs"] {
            std::fs::create_dir_all(root.join(sub)).unwrap();
        }
        std::fs::write(root.join("bin/fx-microloop"), "").unwrap();
        std::env::set_var("HOME", root.join("home"));
        std::env::set_var("XDG_STATE_HOME", root.join("home/.local/state"));
        std::env::remove_var(UNCAGED_FOR_TESTS);
        Homes { _lock: lock, dir, saved }
    }

    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }
}

impl Drop for Homes {
    fn drop(&mut self) {
        for (k, v) in &self.saved {
            match v {
                Some(v) => std::env::set_var(k, v),
                None => std::env::remove_var(k),
            }
        }
    }
}

#[test]
fn the_profile_names_what_the_core_may_reach() {
    let h = Homes::new();
    let root = h.root();
    let r = root.display();
    let state = format!("{r}/home/.local/state/fx-agents");
    let profile = profile(&root.join("bin/fx-microloop"), &root.join("run/s.sock"), &root.join("convo"), 8123).unwrap();
    assert!(Path::new(&state).is_dir(), "the state dir is made before the profile names it");
    assert!(Path::new(&format!("{state}/logs/fx-microloop")).is_dir(), "so is the core's log folder");
    for expected in [
        "(allow network-outbound (remote ip \"localhost:8123\"))".to_string(),
        format!("(remote unix-socket (path-literal \"{r}/run/s.sock\"))"),
        format!("(deny file-read* (subpath \"{r}/home\"))"),
        format!("  (literal \"{r}/bin/fx-microloop\")\n  (subpath \"{r}/convo/attachments\")\n  (subpath \"{state}\")\n  (subpath \"{state}/logs/fx-microloop\")\n)"),
        format!("(allow file-write*\n  (subpath \"/dev\")\n  (subpath \"{state}\")\n  (subpath \"{state}/logs/fx-microloop\")\n)"),
        format!("(deny process-fork)\n(deny process-exec*)\n(allow process-exec (literal \"{r}/bin/fx-microloop\"))\n"),
    ] {
        assert!(profile.contains(&expected), "missing {expected} in\n{profile}");
    }
}

#[test]
fn the_profile_names_no_session_log_and_the_state_dir_once() {
    let h = Homes::new();
    let root = h.root();
    let state = root.join("home/.local/state/fx-agents");
    let profile = profile(&root.join("bin/fx-microloop"), &root.join("run/s.sock"), &root.join("convo"), 8123).unwrap();
    assert_eq!(profile.matches(&format!("(subpath \"{}\")", state.display())).count(), 2, "one read, one write: {profile}");
    assert!(!profile.contains("session-log") && !profile.contains(&format!("{}/logs\"", root.display())), "{profile}");
}

fn envs(cmd: &Command) -> Vec<(String, Option<String>)> {
    cmd.get_envs().map(|(k, v)| (k.to_string_lossy().into_owned(), v.map(|v| v.to_string_lossy().into_owned()))).collect()
}

#[test]
fn the_command_runs_the_core_under_sandbox_exec_through_the_proxy() {
    let _h = Homes::new();
    let cmd = command(Path::new("/x/fx-microloop"), "(version 1)", 8123);
    assert_eq!(cmd.get_program(), OsStr::new(cage::SANDBOX_EXEC));
    assert_eq!(cmd.get_args().collect::<Vec<_>>(), ["-p", "(version 1)", "/x/fx-microloop"]);
    let proxy = Some("http://127.0.0.1:8123".to_string());
    let mut expected: Vec<(String, Option<String>)> = PROXY_VARS.iter().map(|v| (v.to_string(), proxy.clone()))
        .chain(BYPASS_VARS.iter().map(|v| (v.to_string(), None))).collect();
    let mut got = envs(&cmd);
    expected.sort();
    got.sort();
    assert_eq!(got, expected);
}

#[test]
fn a_debug_build_runs_the_fake_core_uncaged_when_asked() {
    let _h = Homes::new();
    std::env::set_var(UNCAGED_FOR_TESTS, "1");
    let cmd = command(Path::new("/x/fx-microloop"), "(version 1)", 8123);
    assert_eq!(cmd.get_program(), OsStr::new("/x/fx-microloop"));
    assert_eq!(cmd.get_args().count(), 0);
    assert!(envs(&cmd).contains(&("HTTPS_PROXY".into(), Some("http://127.0.0.1:8123".into()))), "still through the proxy");
}
