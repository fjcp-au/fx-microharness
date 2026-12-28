//! `run-shell`, `shell-wait` and `shell-interrupt` on the agent's shells held by its toolbox: `held::HOLDING` stands
//! in for a toolbox holding them, so each call goes one-shot, as an exec, to the fake toolbox (`tools::tests::ctx`),
//! which records the request it reads. The harness's own shells, and their `shell-run` lines, are gone (item 105914).

use std::path::PathBuf;

use serde_json::{json, Value};

use super::*;
use crate::conversation;
use crate::cores::Session;
use crate::tools::dispatch;
use crate::tools::tests::{ctx, Ctx};

/// what the fake toolbox answers every exec with
const RAN: &str = "cwd: $/\nshell: sandboxed\nexit code: 0\n--- output ---\nfrom the toolbox";

/// a test with a current conversation, a toolbox holding the shells (or not), and everything back to rest on drop
struct Fx {
    ctx: Ctx,
}

impl Drop for Fx {
    fn drop(&mut self) {
        held::HOLDING.store(false, Ordering::SeqCst);
    }
}

fn root() -> PathBuf {
    PathBuf::from(microprotocol_util::locations::microspace_root())
}

fn fx(holding: bool) -> Fx {
    let ctx = ctx();
    let conversation = conversation::agents_dir().join("2026-11-14-090000+1100");
    std::fs::create_dir_all(&conversation).unwrap();
    std::fs::create_dir_all(root().join("docs")).unwrap();
    conversation::set_current_path(conversation);
    held::HOLDING.store(holding, Ordering::SeqCst);
    ctx.toolbox_ok(RAN);
    Fx { ctx }
}

impl Fx {
    /// the exec the toolbox was asked for: its tool, its `sandboxed` and its arguments
    fn exec(&self) -> (String, bool, Value) {
        let request = self.ctx.request();
        (request["tool"].as_str().unwrap_or_default().to_string(), request["sandboxed"].as_bool().unwrap_or_default(),
         request["args"].clone())
    }

    /// the arguments of the exec the toolbox was asked for
    fn args(&self) -> Value {
        self.exec().2
    }
}

fn call(name: &str, args: Value) -> String {
    let Value::Object(args) = args else { panic!("args") };
    events::with_call("toolu_1", name, &args, true, || dispatch::run_tool(&mut Session::default(), name, &args))
        .map(|o| o.text()).unwrap_or_else(|e| match e {
            dispatch::Fail::BadArgument(why) => format!("bad argument: {why}"),
            dispatch::Fail::Interrupted => "interrupted".into(),
        })
}

fn names(tools: &[Value]) -> Vec<String> {
    tools.iter().filter_map(|t| t["function"]["name"].as_str().map(String::from)).collect()
}

fn run_shell_tool() -> Value {
    dispatch::model_tools().into_iter().find(|t| t["function"]["name"] == "run-shell").unwrap()
}

#[test]
fn without_held_shells_run_shell_is_the_one_shot_spawn_and_the_tools_are_as_they_were() {
    let f = fx(false);
    let tools = dispatch::model_tools();
    assert!(!names(&tools).iter().any(|n| TOOLS.contains(&n.as_str())), "{:?}", names(&tools));
    let run_shell = run_shell_tool();
    for key in ["shell", "name", "resume"] {
        assert!(run_shell["function"]["parameters"]["properties"].get(key).is_none(), "{key}");
    }
    let result = call("run-shell", json!({"command": "ls"}));
    assert!(result.contains("from the toolbox"), "{result}");
    assert_eq!(f.args(), json!({"command": "ls", "timeout": 60}), "the one-shot's own arguments, no shell's");
    let wait = call("shell-wait", json!({"shell": "1"}));
    assert!(wait.starts_with("error: no script tool named 'shell-wait'"), "{wait}");
}

#[test]
fn with_held_shells_run_shell_takes_a_shell_a_name_and_resume_and_the_wait_and_interrupt_tools_follow_it() {
    let _f = fx(true);
    let tools = dispatch::model_tools();
    let names = names(&tools);
    let run = names.iter().position(|n| n == "run-shell").unwrap();
    assert_eq!(&names[run + 1..run + 3], ["shell-wait", "shell-interrupt"]);
    assert!(!names.iter().any(|n| n == "run-shell-unsandboxed"), "no twin: {names:?}");
    let run_shell = run_shell_tool();
    let properties = &run_shell["function"]["parameters"]["properties"];
    assert_eq!((properties["shell"]["type"].as_str(), properties["name"]["type"].as_str(), properties["resume"]["type"].as_str()),
               (Some("string"), Some("string"), Some("boolean")));
    let described = run_shell["function"]["description"].as_str().unwrap();
    assert!(described.contains("NOT killed") && described.contains("named for you"), "{described}");
    assert!(described.ends_with(UNSANDBOXED_SENTENCE), "{described}");
    assert_eq!(run_shell["function"]["parameters"]["required"], json!(["command"]));
}

#[test]
fn a_command_goes_to_the_toolbox_as_an_exec_and_its_result_is_the_toolbox_s() {
    let f = fx(true);
    f.ctx.no_gate();
    let result = call("run-shell", json!({"command": "echo hello"}));
    assert!(result.starts_with(RAN), "{result}");
    assert_eq!(f.exec(), ("run-shell".to_string(), true, json!({"command": "echo hello", "timeout": 60})));
}

#[test]
fn a_shell_is_shown_by_its_label_else_the_name_its_id_gives() {
    let _f = fx(true);
    conversation::set_current_path(conversation::agents_dir().join("2026-11-07-010203+1100-engineer"));
    // the first of a kind is plain, a later one has its number (item 141117)
    assert_eq!(shown("!", None), "unsandboxed");
    assert_eq!(shown("1", None), "sandboxed", "never the agent's name");
    assert_eq!(shown("2", None), "sandboxed-2");
    assert_eq!(shown("4", None), "sandboxed-4");
    assert_eq!(shown("2", Some("cargo-build")), "cargo-build", "a label wins, with no (id)");
    assert_eq!(shown("9", None), "9", "an id of no shell is shown as it is");
    // no agent name: the same
    conversation::set_current_path(conversation::agents_dir().join("2026-11-07-020304+1100"));
    assert_eq!(shown("!", None), "unsandboxed");
}

#[test]
fn a_shown_name_means_its_shell_and_any_other_stands_for_itself() {
    assert_eq!(id_of("sandboxed"), "1");
    assert_eq!(id_of("sandboxed-4"), "4");
    assert_eq!(id_of("unsandboxed"), "!");
    // the old shown names of the first of each kind still mean their shells: a stored name, or an agent used to them
    assert_eq!(id_of("sandboxed-1"), "1");
    assert_eq!(id_of("unsandboxed-1"), "!");
    for none in ["sandboxed-0", "sandboxed-5", "sandboxed-02", "unsandboxed-2", "unsandboxed-01"] {
        assert_eq!(id_of(none), none, "a reserved name of no shell stands for itself: the toolbox refuses it");
    }
    // a name the toolbox knows, or a number, goes as given
    assert_eq!(id_of("cargo-build"), "cargo-build");
    assert_eq!(id_of("2"), "2");
}

#[test]
fn the_execs_carry_the_id_a_shown_name_means() {
    let f = fx(true);
    call("run-shell", json!({"command": "true", "shell": "sandboxed-2"}));
    assert_eq!(f.args()["shell"], "2");
    call("shell-wait", json!({"shell": "sandboxed-3"}));
    assert_eq!(f.exec(), ("shell-wait".to_string(), true, json!({"shell": "3", "timeout": 60})));
    call("shell-interrupt", json!({"shell": "sandboxed-4"}));
    assert_eq!(f.exec(), ("shell-interrupt".to_string(), true, json!({"shell": "4"})));
}

#[test]
fn run_shell_refuses_the_host_shell_by_its_shown_name() {
    let f = fx(true);
    for name in ["unsandboxed", "unsandboxed-1"] {
        let result = call("run-shell", json!({"command": "whoami", "shell": name}));
        assert!(result.starts_with("error: nothing ran --- `run-shell` never runs in shell `!`"), "{name}: {result}");
    }
    assert!(!f.ctx.spawned());
}

#[test]
fn a_name_of_the_reserved_form_is_refused_and_nothing_runs() {
    let f = fx(true);
    for reserved in ["sandboxed", "unsandboxed", "sandboxed-1", "sandboxed-9", "unsandboxed-1", "unsandboxed-12"] {
        let result = call("run-shell", json!({"command": "ls", "name": reserved}));
        assert!(result.starts_with("error: nothing ran --- ") && result.contains("is not a shell name"), "{reserved}: {result}");
        assert!(result.contains("never `sandboxed`, `unsandboxed`, `sandboxed-<n>` or `unsandboxed-<n>`"), "{result}");
    }
    // only the forms are reserved
    assert_eq!(reserved("sandboxed"), Some(Some("1".to_string())));
    assert_eq!(reserved("unsandboxed"), Some(Some("!".to_string())));
    assert!(reserved("sandboxed-x").is_none() && reserved("sandboxedx").is_none() && reserved("my-sandboxed-1").is_none());
    assert!(!f.ctx.spawned());
}

#[test]
fn the_descriptions_say_the_shells_are_the_agent_s_own() {
    let named = RUN_SHELL_NAMED.as_str();
    assert!(named.contains("named for you") && named.contains("own shell, `sandboxed`,") && named.contains("`sandboxed-2`")
            && named.contains("pass `name`"), "{named}");
    assert!(!named.contains("<you>") && !RUN_SHELL.contains("sandboxed-2"));
    assert!(UNSANDBOXED_SENTENCE.contains("in your own unsandboxed shell, `unsandboxed`,")
            && UNSANDBOXED_SENTENCE.contains("`unsandboxed: true`") && UNSANDBOXED_SENTENCE.contains("`shell` and `name` are then ignored"),
            "{UNSANDBOXED_SENTENCE}");
    // no description names a first shell with its number
    for text in [named, SHELL_ARG, NAME_ARG.as_str(), UNSANDBOXED_SENTENCE] {
        assert!(!text.contains("sandboxed-1`"), "{text}");
    }
    assert!(SHELL_ARG.contains("your own shell"));
    // the derived name first, then the number
    assert!(SHELL_ARG.find("`sandboxed`").unwrap() < SHELL_ARG.find("'1'").unwrap(), "{SHELL_ARG}");
}

#[test]
fn a_named_shell_and_a_timeout_go_on_the_exec() {
    let f = fx(true);
    call("run-shell", json!({"command": "false", "shell": "2", "timeout": 5}));
    assert_eq!(f.args(), json!({"command": "false", "shell": "2", "timeout": 5}));
}

#[test]
fn shell_interrupt_waits_the_toolbox_s_default_unless_told() {
    let f = fx(true);
    call("shell-interrupt", json!({"shell": "1"}));
    assert_eq!(f.args(), json!({"shell": "1"}));
    call("shell-interrupt", json!({"shell": "1", "timeout": 9}));
    assert_eq!(f.args(), json!({"shell": "1", "timeout": 9}));
    let junk = call("shell-wait", json!({"shell": "1", "timeout": "soon"}));
    assert!(junk.starts_with("bad argument"), "junk is the model's to fix: {junk}");
}

#[test]
fn an_unsandboxed_call_asks_first_then_goes_unsandboxed_with_no_shell() {
    let f = fx(true);
    f.ctx.gate(true);
    call("run-shell", json!({"command": "whoami", "shell": "2", "unsandboxed": true}));
    assert_eq!(f.ctx.prompt_subjects(), vec!["unsandboxed run-shell: whoami".to_string()], "asked once, never twice");
    assert_eq!(f.exec(), ("run-shell".to_string(), false, json!({"command": "whoami", "timeout": 60})),
               "the toolbox picks shell `!` by `sandboxed`");
}

#[test]
fn the_sandboxed_tool_never_reaches_shell_bang_and_the_twin_still_does() {
    let f = fx(true);
    f.ctx.gate(true);
    for shell in ["!", " ! ", "engineer!", "unsandboxed (!)", "2!", "!2"] {
        let result = call("run-shell", json!({"command": "whoami", "shell": shell}));
        assert!(result.starts_with("error: nothing ran --- `run-shell` never runs in shell `!`"), "{shell:?}: {result}");
        assert!(result.contains("pass `unsandboxed: true`"), "it says where to go instead: {result}");
    }
    assert!(!f.ctx.spawned());
    assert!(f.ctx.prompt_subjects().is_empty(), "no approval was asked: the call was refused outright");
    // the twin, behind its approval, still runs in `!`, whatever `shell` and `name` it was given
    call("run-shell", json!({"command": "whoami", "shell": "!", "name": "x", "unsandboxed": true}));
    assert_eq!(f.ctx.prompt_subjects(), vec!["unsandboxed run-shell: whoami".to_string()]);
    assert_eq!(f.exec(), ("run-shell".to_string(), false, json!({"command": "whoami", "timeout": 60})));
}

#[test]
fn every_exec_says_from_the_tool_name_whether_the_call_was_sandboxed() {
    let f = fx(true);
    f.ctx.gate(true);
    // a model argument of that name changes nothing, in either tool
    call("run-shell", json!({"command": "true", "sandboxed": false}));
    assert!(f.exec().1);
    call("run-shell", json!({"command": "true", "unsandboxed": true, "sandboxed": true, "shell": "2"}));
    assert!(!f.exec().1);
}

#[test]
fn a_declined_unsandboxed_call_runs_nothing() {
    let f = fx(true);
    f.ctx.gate(false);
    assert_eq!(call("run-shell", json!({"command": "rm -rf /", "unsandboxed": true})), "user declined to run this command");
    assert!(!f.ctx.spawned());
}

#[test]
fn a_filter_goes_on_the_exec_as_given() {
    let f = fx(true);
    call("run-shell", json!({"command": "cargo test", "filter": "^test result"}));
    assert_eq!(f.args()["filter"], "^test result");
}

#[test]
fn head_and_tail_go_on_the_exec_as_numbers_and_zero_is_none() {
    let f = fx(true);
    call("run-shell", json!({"command": "make", "head": 5, "tail": "7"}));
    let args = f.args();
    assert_eq!((args["head"].as_u64(), args["tail"].as_u64()), (Some(5), Some(7)));
    call("run-shell", json!({"command": "make", "head": 0}));
    assert!(f.args().get("head").is_none(), "{}", f.args());
}

#[test]
fn both_run_shell_tools_offer_head_and_tail() {
    let _f = fx(true);
    for t in dispatch::model_tools().iter().filter(|t| t["function"]["name"].as_str().is_some_and(|n| n.starts_with("run-shell"))) {
        for key in ["head", "tail"] {
            assert_eq!(t["function"]["parameters"]["properties"][key]["type"], "integer", "{t}");
        }
    }
}

#[test]
fn a_bad_filter_is_an_error_and_nothing_runs() {
    let f = fx(true);
    let result = call("run-shell", json!({"command": "ls", "filter": "("}));
    assert!(result.starts_with("error: bad filter"), "{result}");
    assert!(!f.ctx.spawned());
}

#[test]
fn run_shell_offers_the_filter() {
    let _f = fx(true);
    assert_eq!(run_shell_tool()["function"]["parameters"]["properties"]["filter"]["type"], "string");
}

#[test]
fn the_claude_code_core_is_offered_the_filter_with_the_real_tail_size() {
    let _f = fx(true);
    let tools = crate::cores::toolhost::mcp_tools();
    let want = format!("last {} lines", tp::shell::FAILURE_TAIL_LINES);
    let t = tools.iter().find(|t| t["name"] == "run-shell").unwrap();
    let text = t["inputSchema"]["properties"]["filter"]["description"].as_str().unwrap();
    assert!(text.contains(&want), "{text}");
}

#[test]
fn the_tool_says_calls_in_one_block_run_side_by_side() {
    let _f = fx(true);
    let run_shell = run_shell_tool();
    let description = run_shell["function"]["description"].as_str().unwrap();
    assert!(description.contains("in one block run side by side") && description.contains("name the same shell run one after the other"),
            "{description}");
    assert!(run_shell["function"]["parameters"]["properties"]["shell"]["description"].as_str().unwrap()
        .contains("a busy one queues the command behind its own"));
}

#[test]
fn a_name_goes_on_the_exec() {
    let f = fx(true);
    call("run-shell", json!({"command": "cargo build", "name": "cargo-build"}));
    assert_eq!(f.args(), json!({"command": "cargo build", "name": "cargo-build", "timeout": 60}));
    call("run-shell", json!({"command": "cargo build", "shell": "cargo-build"}));
    assert_eq!(f.args()["shell"], "cargo-build", "a name is sent as the call said it: the toolbox knows it");
}

#[test]
fn a_bad_name_is_an_error_and_nothing_runs() {
    let f = fx(true);
    for bad in ["Cargo Build", "2", "a--b", "-a", "a-", &"x".repeat(25)] {
        let result = call("run-shell", json!({"command": "ls", "name": bad}));
        assert!(result.starts_with("error: nothing ran --- "), "{result}");
        assert!(result.contains("is not a shell name"), "{result}");
        assert!(result.contains("up to 24 characters"), "{result}");
    }
    assert!(!f.ctx.spawned());
}

// --- resume ----------------------------------------------------------------------------------------

#[test]
fn resume_is_described_for_the_model() {
    let _f = fx(true);
    let described = run_shell_tool()["function"]["parameters"]["properties"]["resume"]["description"].as_str().unwrap().to_string();
    for part in ["runs again in this shell when the macrospace reopens", "never a build, a test or a release", "it needs `name`",
                 "`resume: yes`"] {
        assert!(described.contains(part), "{part:?} in {described}");
    }
}

#[test]
fn a_resumed_command_goes_on_the_exec_and_only_when_asked() {
    let f = fx(true);
    f.ctx.no_gate();
    call("run-shell", json!({"command": "\nwhile true; do sleep 300; done\n", "name": "now-wave", "resume": true}));
    let args = f.args();
    assert_eq!((args["resume"].as_bool(), args["name"].as_str()), (Some(true), Some("now-wave")));
    // left out or false, the exec has no `resume`
    for args in [json!({"command": "make", "name": "b"}), json!({"command": "make", "name": "b", "resume": false})] {
        call("run-shell", args);
        assert!(f.args().get("resume").is_none(), "{}", f.args());
    }
}

#[test]
fn resume_is_refused_unsandboxed_without_a_name_or_with_more_than_one_line_before_anything_runs() {
    let f = fx(true);
    f.ctx.gate(true);
    let cases = [
        (json!({"command": "while true; do sleep 1; done", "name": "w", "resume": true, "unsandboxed": true}), "never goes with `unsandboxed: true`"),
        (json!({"command": "while true; do sleep 1; done", "resume": true}), "`resume` needs `name`"),
        (json!({"command": "while true; do sleep 1; done", "name": "", "resume": true}), "`resume` needs `name`"),
        (json!({"command": "cd web\nnpm run dev", "name": "dev-server", "resume": true}), "a command of one line"),
    ];
    for (args, why) in cases {
        let result = call("run-shell", args.clone());
        assert!(result.starts_with("error: nothing ran --- ") && result.contains(why), "{args}: {result}");
    }
    assert!(!f.ctx.spawned());
    assert!(f.ctx.prompt_subjects().is_empty(), "the twin's `resume` is refused before the human is asked");
}

#[test]
fn resume_is_refused_when_the_toolbox_holds_no_shells() {
    // the command would run in a shell of its own, which never comes back
    let f = fx(false);
    f.ctx.no_gate();
    let result = call("run-shell", json!({"command": "while true; do sleep 1; done", "name": "w", "resume": true}));
    assert!(result.starts_with("error: nothing ran --- no shell held for this agent can be brought back"), "{result}");
    assert!(result.contains("the shell won't come back"), "{result}");
    assert!(!f.ctx.spawned());
}
