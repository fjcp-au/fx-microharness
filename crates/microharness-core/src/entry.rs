//! Entry point: the `--init`, `--print-defaults`,
//! `--print-system-prompt` and `--set-title` fast exits (config-free), then
//! the launch flags, the startup sequence, and the protocol session.
//! A session is always the JSONL protocol on stdin/stdout (there is no mode
//! flag): the hello, then every inbound line is protocol, and EOF on stdin
//! is the exit --- at the prompt, at a gate, or mid-turn.


use serde_json::json;
use microharness_config::config::{self, Fallible, Fatal};
use microharness_events::gates::{self, GateEnd, Prompted};
use microharness_events::events::{self, Event, Severity, Voice};
use microharness_events::events::Activity;
use crate::cores::{self, link, Session};
use crate::conversation::{self, providers, system_prompt};
use microharness_events::record;
use crate::ui::slash_commands;
use microharness_events::osc;
use crate::{init, startup, tools};
use microprotocol_util::sessionlog;
use microprotocol::ui_events::{ReplayReason, ORIGIN_HARNESS, ORIGIN_MAIL};
use microprotocol::agents::StartRefusal;

/// bare words (no slash) that act as their slash command --- nothing else does
const BARE_QUIT: [&str; 2] = ["quit", "exit"];

const USAGE: &str = "usage: fx-microharness [-h] [-V] [-p NAME] [-m MODEL] [--cwd DIR] [--home DIR] [--anonymous] [--export-env]\n                        [--check] [--safe-mode [--provider-url URL --model MODEL]]\n                        [--file PATH --view VIEW] [--scratch [NAME]] [--name NAME] [--pin-provider NAME]\n                        [--pin-model MODEL] [--tier TIER] [--starter STARTER] [--role ROLE] [--log-level LEVEL] [NAME]\n       fx-microharness --set-default-provider NAME [--macrospace DIR]\n       fx-microharness --unset-default-provider [--macrospace DIR]\n       fx-microharness --add-claude-account NAME | --claude-account NAME | --remove-claude-account NAME\n       fx-microharness --claude-accounts [--json]\n       fx-microharness --delete-agent TARGET [--json]
       fx-microharness --archive-agent TARGET [--by WHO] [--json]
       fx-microharness --sweep-archive DAYS [--json]
       fx-microharness --emergency-on|--emergency-off --agent TARGET [--by WHO] [--json]
       fx-microharness --rename-agent TARGET NAME
       fx-microharness --new-agent-from-copy PATH
       fx-microharness --list-agents [--json]
       fx-microharness --list-tools [--json]
       fx-microharness --check-data [--microspace PATH]...
       fx-microharness --check-clashes [--microspace PATH]...";

const HELP: &str = "minimal agentic coding harness

A session speaks the JSONL protocol on stdin/stdout (docs/protocol.md):
one JSON object per line both ways --- events and gate requests out;
submissions, gate replies, interrupts and quit in. EOF on stdin ends the
session wherever it is (at the prompt it is the quit; at a gate it is the
fail-closed answer). There is no session mode: front ends (fx-microscope,
Macroscope, a script) spawn this binary and speak the protocol; the
human's terminal UI is fx-microscope, which launches the core beside
itself.

positional arguments:
  NAME                  the agent to open, a name (or full directory name, stamp prefix, slug or unique time) as
                        /agent takes, or '-' for a brand-new agent; default resumes the current agent (or the
                        newest). an agent that another running process holds is never opened --- the rest are listed and
                        the process exits

options:
  -h, --help            show this help message and exit
  -V, -v, --version     show program's version number and exit
  -p, --provider NAME   override the [inference] provider from config.toml --- a full name or the shortest substring
                        unique to one provider, as /provider takes; with an api-key in secrets/credentials.toml
  -m, --model MODEL     override the model: a model of the resolved provider (a name, an id or a unique fragment, as /model
                        takes; any other text goes to the endpoint as the raw id); with --safe-mode and --provider-url it is
                        the endpoint's raw id
  --cwd DIR             the agent's working directory to start in: relative to the microspace root (or absolute
                        inside it), an existing directory, checked as a cd is. it overrides a resumed agent's
                        saved one; outside the microspace, or not a directory, is a usage error
  --home DIR            the new agent's home, checked as --cwd is (the root, unless this sets another); its
                        package is made in that folder's agents/ folder. The home is where each turn ends and a start or
                        resume begins (docs/agent-home.md); a resumed agent keeps its own; --cwd outranks the home
                        for this start
  --anonymous           accept a launch directory with no .microspace/, as an anonymous microspace: nothing is written
                        into it; its agents and state live in $(user-state)/anonymous/<slug>/,
                        and only the global config applies. a directory with a .microspace/ opens as usual; the home
                        directory, and any directory holding it (/ included), is refused
  --log-level LEVEL     the level of the harness's log, $(user-state)/logs/fx-microharness/, and of its core's, toolbox's
                        and proxy's: trace, debug, info, warning, error or critical; it beats [harness] log-level
                        (default info)
  --export-env          print the merged [toolbox.env] (global + microspace) as `export NAME=value` lines and exit --- for
                        a .envrc: eval '$(fx-microharness --export-env)'
  --check               validate global and microspace config and setup (required keys, provider resolution, api key,
                        rules paths, curated scripts) and exit --- non-zero if anything would stop or degrade a session
  --check --defaults FILE
                        check that FILE would load as tier 1 (its header's hash, its TOML, the tier checks) and exit
  --safe-mode           start with the config's broken parts left out, to fix them with MICA's help: each error is listed
                        at the top of the session, a broken [toolbox] runs on the built-in default rules (never looser),
                        and with no working provider it falls back to the first that works, then --provider-url, then
                        the claude core. the prompt and tab title say [SAFE MODE]
  --provider-url URL    with --safe-mode and --model (the endpoint's model id): an OpenAI-compatible endpoint to fall back on (the full URL, e.g.
                        http://localhost:11434/v1/chat/completions; a key, if it needs one, in credentials.toml's
                        [safe-mode] api-key, or in MICA_SAFE_MODE_API_KEY when that file is what broke)
  --file PATH           file mode, under a macro harness: a file agent, about one file (relative to the microspace root),
                        the agent's focus, beside its view; the agent is the file's own (NAME, or '-' for
                        a file with none yet). a folder agent's tools, shells and slash commands, plus the view's tools
                        and the file tools (fx-microprotocol's docs/file-sessions.md)
  --view VIEW           with --file: the view beside it, 'editor' (MICA edits through it) or 'viewer'
  --scratch [NAME]      start a new agent in the one scratch microspace, scratch/ in the scratch macrospace,
                        $(user-state)/scratch/ (made on first use), named NAME if given (refused when an agent
                        there has that name); for an agent that belongs to no project. not
                        with --anonymous or --file; the positional NAME is the agent's name here
  --name NAME           start a new agent with this name, its package made as <slug>.agent: refused, with the text on
                        stderr, when its name or its slug is taken (exit 81), or it is reserved. for an agent another
                        one starts (agent-starting)
  --pin-provider NAME   pin the new agent to this provider (a full name or a unique fragment, as /provider takes it),
                        written to its meta.json at the start; one that matches none exits 79 with the text
  --pin-model MODEL     pin the new agent to this model (as /model takes it) of the pinned provider, else of the
                        config's; written to its meta.json at the start; one that matches none and is no model id
                        exits 80
  --starter STARTER     who started the new agent, kept in its meta.json: CODE/STAMP (the macromail code and the
                        conversation stamp of an agent), or the human. shown to the model in the first turn's context
  --role ROLE           the new agent's role, kept in its meta.json and shown to the model: any name of letters, digits,
                        '-' and '_' (docs/roles.md); its roles/ROLE/ folders add to the prompt, its config sets the tier
  --tier TIER           pin the new agent to this tier (a full name or a unique fragment, as /tier takes it): it runs the
                        model each provider maps to the tier, on the [inference] provider, and follows the config when
                        that moves (docs/model-tiers.md); written to its meta.json at the start
                        the flags above make a new agent: with no NAME to open, or '-'

$(user-config) is ~/.config/fx-agents/ and $(user-state) ~/.local/state/fx-agents/ (each XDG base moves its
folder).

fast exits (handled before any config loads; they never start a session):
  --set-title TEXT      set the terminal tab title to TEXT and exit
  --init USER|MICROSPACE|ALL [--force]
                        create a fresh config dotdir from shipped templates
  --print-defaults      print the shipped defaults (tier 1, $(user-config)/microspace.toml as this release ships it,
                        with its header) and exit
  --reference [--defaults FILE]
                        print the config reference (every key the defaults set, with its kind and default; from FILE,
                        else the built-in copy) and exit
  --print-system-prompt print the shipped system prompt ($(user-config)/SYSTEM-PROMPT.md as this release ships it,
                        with its header) and exit
  --save-emergency      save a known-good copy of this install to $(user-state)/emergency/ (the previous copy stays as
                        emergency.prev/), with a config of its own: the shipped defaults, one Anthropic API provider
                        (anthropic-opus) and its API key copied from the live credentials; writes the launcher
                        ~/.local/bin/mics-emergency (--prev, --check) for when the normal installs won't start
  --prompt-hashes [PATH]
                        print the hashes of the shipped system prompt and the core tool list (what every request
                        begins with), and exit; a release saves them as prompt-hashes.txt
  --prompt-change OLD [PATH]
                        compare those hashes with OLD (the last release's prompt-hashes.txt); when either changed,
                        say how many warm agents an install sends cold and about how many tokens they write again
  --tool-budget [PATH]  print what the tool list costs a session in the microspace at PATH (default: here), in
                        tokens: the core (the tools sent in full) and the catalogue (a line per deferred tool), and exit
  --usage [--json]      print the account's newest usage figures and exit: per source its status and when it was
                        seen, then each window's share used and its reset, in local time; --json prints
                        $(user-state)/usage-limits.json as it is. only the claude core reports them
  --start-window        open the Claude subscription's next 5-hour window and exit: one shot, safe to run as often
                        as you like. when [usage] start-window is on, the local time is inside
                        start-window-hours and the 5-hour window's reset has passed, it sends the smallest request
                        through Claude Code and saves the figures it brings back; else it says why it did nothing
  --delete-agent TARGET [--json]
                        delete one agent of this microspace and exit, as /agent-delete does: no session, no
                        config, no provider, no network, never a prompt. TARGET is what /agent-delete takes (the full
                        directory name, stamp prefix, slug or unique time); an archived agent (z_archive/) is
                        never matched. it takes the agent's lock (refusing one a live session holds), moves it to
                        the Bin (the Finder can put it back; off macOS it is removed), and clears the mail recipient
                        if it was one. exit 0 and one line on stdout: 'moved NAME to the Bin' ('deleted NAME' off
                        macOS), with ' (it was the mail recipient: cleared)' when so; else one line on stderr, 'fx-microharness:
                        error: ...', and the exit code says why: 1 I/O error, 2 usage error, 3 not found, 4 ambiguous
                        (the matches are named), 5 locked by a live session. with --json each line is one JSON object:
                        {\"deleted\": NAME, \"bin\": PATH|null, \"mail_recipient_cleared\": BOOL} on stdout, {\"error\": KIND, \"message\":
                        TEXT, ...} on stderr, KIND one of not-found, ambiguous (with \"matches\"), locked and io (with
                        \"conversation\")
  --archive-agent TARGET [--by WHO] [--json]
                        archive one agent of this microspace and exit: no session, no config, no provider, no
                        network, never a prompt. TARGET is what --delete-agent takes. it takes the agent's lock
                        (refusing one a live session holds), moves it into the z_archive/ beside it, deletes its
                        $(tmp)/, writes the archived mark (at, by) into its meta.json and removes its ended mark,
                        and clears the mail recipient if it was one. WHO is who asked (default: the human at the terminal; auto for the
                        macro harness's timer). exit 0 and one line on stdout: 'archived NAME to PATH'; with --json
                        {\"conversation\": NAME, \"archived\": PATH, \"mail_recipient_cleared\": BOOL}, PATH from the
                        microspace root. the errors and exit codes are --delete-agent's (an archived agent is not
                        found)
  --sweep-archive DAYS [--json]
                        delete every archived agent of this microspace (under a z_archive/) whose archived mark is
                        more than DAYS days old, and exit; one with no mark is never touched. each deletion takes
                        the agent's lock and is audited as by sweep. one line on stdout per agent deleted, 'deleted
                        PATH', and a warning on stderr for each that could not be; with --json one object,
                        {\"deleted\": [PATH...], \"failed\": [{\"agent\": PATH, \"message\": TEXT}...]}. exit 0, 1 when a
                        deletion failed, 2 usage error (DAYS is 1 or more)
  --emergency-on|--emergency-off --agent TARGET [--by WHO] [--json]
                        switch one inactive agent of this microspace to the emergency provider ([inference]
                        emergency-provider), or back, and exit, as /emergency-on and /emergency-off do for a live
                        agent: no session, no provider, no network, never a prompt. TARGET is what --delete-agent
                        takes. it takes the agent's lock (refusing one a live session holds, exit 5), writes the
                        mark and the override, and lifts a limit the switch ends (or holds it again on --emergency-off).
                        WHO is recorded as the one who asked (default: the human at the terminal). exit 0 and one line on stdout: the
                        outcome (switched, already, not-switched or refused); with --json one AgentResult object;
                        1 I/O error or not switched, 2 usage error, 5 locked by a live session
  --rename-agent TARGET NAME
                        rename one inactive agent of this microspace and exit, as /agent-rename does: no session, no
                        config, no provider, no network, never a prompt. TARGET is what /agent-delete takes (the stamp or
                        the directory name); NAME gives the slug, appended to the stamp, and is kept as typed in the
                        agent's meta.json. exit 0 and the new directory name on stdout; else the reason on stderr, and
                        the exit code says why: 1 refused (a name another agent has, a name with no slug, no such agent,
                        an ambiguous target, an I/O error), 2 usage error, 3 locked by a live session (rename a live agent
                        through its session: the rename-agent request). any other code is a refusal
  --new-agent-from-copy PATH
                        make a copied agent package an agent of its own and exit: no session, no config, no provider, no
                        network, never a prompt. PATH is the package folder, from the microspace root or absolute. it gets
                        a new stamp in agent.json and conversation/meta.json; its claude-session and any copied lock record
                        go. exit 0 and the new stamp on stdout; else the reason on stderr: 1 refused (no live package of
                        this microspace there, an I/O error), 2 usage error, 3 locked by a live session. any other code
                        is a refusal
  --set-default-provider NAME [--macrospace DIR]
                        set [inference] provider to a provider (a full name or a unique fragment, as /provider takes it)
                        and exit: in $(user-config)/microspace.local.toml, the global default, or with --macrospace DIR in
                        DIR/.macrospace/microspace.local.toml, that macrospace's own default, which wins over it. every
                        agent that follows that default moves to it at its next turn. says which agents, microspaces and
                        macrospaces will not follow (an agent that pins a provider, a microspace whose own config sets
                        one or leaves it out of allowed-providers, a macrospace with a default of its own). a shorthand
                        is refused: it is one model, not a provider. runs from any folder: no microspace is needed. exit 0
                        when set, 1 when refused
  --unset-default-provider [--macrospace DIR]
                        remove [inference] provider from the same file and exit, so the broader level applies again:
                        the global default's file has the shipped default behind it, a macrospace's has the global
                        default. says what applies now and from which file, and when a tracked file of the same level
                        (DIR/.macrospace/microspace.toml) still sets it, which only a hand edit clears. a file that does
                        not set it is said and left alone: exit 0. DIR holds a .macrospace/ and is not the scratch macrospace
  --add-claude-account NAME
                        sign in to another Claude Code account and record it as NAME (lowercase letters, digits and
                        hyphens, not `anthropic` or `default`), in its own config directory (~/.claude-NAME) that shares the sessions of
                        ~/.claude; runs `claude auth login` here and waits for it. records nothing when the sign-in fails
                        or is another account's. does not switch to it. no microspace is needed. exit 0 when added, 1 when
                        refused
  --claude-account NAME
                        make NAME the active Claude Code account: every agent moves to it as its next turn begins, and the
                        usage figures follow. `anthropic` (or `default`) is ~/.claude's account. says when the account is limited, and that agents stay held until it resets.
                        exit 0 when switched (or already active), 1 when refused
  --claude-accounts [--json]
                        list the Claude Code accounts, the active one marked `*`, with each one's email and last usage
                        figures; --json gives the same as one JSON object. exit 0
  --remove-claude-account NAME
                        forget the account NAME and delete its config directory (not the shared sessions) and its figures;
                        its sign-in stays in the keychain, and the output says which item to delete. refused for `anthropic`
                        (`default`) and for the active account. exit 0 when removed, 1 when refused
  --list-agents [--json]
                        list the agents of this microspace and exit: no session, no config, no provider, no
                        network. most recently active first, one line each: the short name (the slug; else the stamp's
                        six-digit time when no other agent has it; else the stamp), when it was last active,
                        the directory name, and who holds it. an archived agent (z_archive/) is never listed.
                        with --json one JSON array on stdout, each item
                        with stamp, id (the directory name), slug (or null), short, last_active (RFC 3339),
                        held (BOOL) and about (a file agent's subject, or null); also last_human (RFC 3339, when a
                        human last spoke to it; the key is absent when never), and name and holder, which
                        may change. exit 0 (an empty list too) or 2 for a usage error
  --list-tools [--json]
                        list the tools this build ships and exit: no session, no config, no provider, no network.
                        the builtins, the toolbox's shipped tools, the harness's own and the slash commands' tools,
                        whether or not a session would offer them; never a curated script or an MCP server's tool.
                        sorted by name, one line each: the name, where it runs and its gate. with --json one JSON
                        array on stdout, each item with name, runs (either: sandboxed, or on the host with
                        unsandboxed: true; host; harness) and gate (none; approve-unsandboxed: y/N with
                        unsandboxed: true, unless a pass is open; approve: y/N every call; approve-or-pass: y/N
                        unless a pass is open; approve-or-read-pass: y/N unless a site read pass covers it;
                        reported: no prompt, every run audited). exit 0, or 2 for a usage error
  --check-data [--microspace PATH]...
                        check every file MICA reads against the current format and exit: read-only, no session, no
                        provider, no network, nothing written, locked or moved. it prints one JSON line on stdout for
                        each file it can't read, {\"path\": FILE, \"reason\": TEXT}. exit 0 when all is current, 1 when it
                        listed anything, 2 when the check itself failed. it covers the user level ($(user-config)'s
                        credentials and tier files, $(user-state)'s usage-limits.json) and each microspace's tier files,
                        merged tables, agents' meta.json and current segments; the microspaces are the PATHs
                        given, or with none the current directory's (others are not checked). a session runs the same
                        check at startup and refuses to start on any finding (--safe-mode reports the findings instead)
  --check-clashes [--microspace PATH]...
                        list the refusals about names and exit: a rule, a skill, a script or an MCP server defined at two
                        levels (the user's, the macrospace's, the microspace's), and an MCP server nothing OKs. read-only,
                        no session. it prints one line, ROOT: MESSAGE, for each. exit 0 when there is none, 1 when it
                        printed any, 2 for a usage error. the microspaces are the PATHs given, or with none the current
                        directory's";

/// the CLI's flags
#[derive(Default)]
struct Args {
    provider: Option<String>,
    convo: Option<String>,
    /// `--cwd DIR` as given; resolved once the microspace is known
    cwd: Option<String>,
    /// `--home DIR` as given; resolved once the microspace is known: the new agent's home, whose `agents/` folder holds its package
    home: Option<String>,
    /// `--anonymous`: a folder without .microspace/ is accepted
    anonymous: bool,
    export_env: bool,
    check: bool,
    /// `--safe-mode`, with its fallback endpoint
    safe_mode: bool,
    provider_url: Option<String>,
    model: Option<String>,
    /// `--file PATH` and `--view VIEW`: file mode
    file: Option<String>,
    view: Option<microprotocol::file_session::View>,
    /// `--scratch [NAME]`: Some, with the name given (the positional, or `--scratch=NAME`)
    scratch: Option<Option<String>>,
    /// `--name NAME`: the new agent's name
    name: Option<String>,
    /// `--pin-provider NAME`, `--pin-model MODEL` and `--tier TIER`: pins written to the new agent's meta.json
    pin_provider: Option<String>,
    pin_model: Option<String>,
    tier: Option<String>,
    /// `--starter STARTER` and `--role ROLE`: kept in the new agent's meta.json
    starter: Option<String>,
    role: Option<String>,
    /// `--log-level LEVEL`: beats `[harness] log-level`
    log_level: Option<microprotocol_log::Level>,
}

/// the launch flags that start a new agent for another one (agent-starting)
const STARTING_FLAGS: [&str; 6] = ["--name", "--pin-provider", "--pin-model", "--tier", "--starter", "--role"];

/// a role as it is kept: any role's name (135630), trimmed and in lower case; None for one that can be no folder's name,
/// or `default` (the word for none)
fn role_kept(text: &str) -> Option<String> {
    crate::roles::name_of(text)
}

impl Args {
    /// any of the flags that start a new agent for another one
    fn starting(&self) -> bool {
        [&self.name, &self.pin_provider, &self.pin_model, &self.tier, &self.starter, &self.role].iter().any(|f| f.is_some())
    }
}

fn usage_error(message: &str) -> Fatal {
    eprintln!("{USAGE}\nfx-microharness: error: {message}");
    Fatal::Code(2)
}

/// a start refused for a reason a starter can act on: said as `main` says any fatal message, then the reason's exit
/// code (78 bad-config, 79 bad-provider, 80 bad-model, 81 name-taken), which maha reads before the words. An error that
/// is already a code keeps it
fn refused_for(reason: StartRefusal, e: Fatal) -> Fatal {
    match e {
        Fatal::Message(m) => {
            say_fatal(&m);
            Fatal::Code(reason.exit_code().unwrap_or(1))
        }
        code => code,
    }
}

pub(crate) fn say_fatal(m: &str) {
    crate::logging::critical(&format!("cannot go on: {m}"));
    eprintln!("{m}");
}

/// argparse's grammar: short/long options with attached or separate values,
/// `--` ends options, one optional positional
fn parse_args(argv: &[String]) -> Fallible<Option<Args>> {
    let mut args = Args::default();
    let mut i = 0;
    let mut positional_only = false;
    while i < argv.len() {
        let a = argv[i].as_str();
        let value_for = |flag: &str, inline: Option<&str>, i: &mut usize| -> Fallible<String> {
            if let Some(v) = inline {
                return Ok(v.to_string());
            }
            *i += 1;
            argv.get(*i).filter(|v| !v.starts_with('-') || v.len() == 1 || v.contains(' '))
                .cloned().ok_or_else(|| usage_error(&format!("argument {flag}: expected one argument")))
        };
        if positional_only || !a.starts_with('-') || a == "-" {
            if args.convo.is_some() {
                return Err(usage_error(&format!("unrecognized arguments: {a}")));
            }
            args.convo = Some(a.to_string());
        } else if a == "--" {
            positional_only = true;
        } else if a == "-h" || a == "--help" {
            println!("{USAGE}\n\n{HELP}");
            return Ok(None);
        } else if a == "-V" || a == "-v" || a == "--version" {
            println!("fx-microharness {} [R]", microharness_config::VERSION);
            return Ok(None);
        } else if a == "--cwd" || a.starts_with("--cwd=") {
            args.cwd = Some(value_for("--cwd", a.strip_prefix("--cwd="), &mut i)?);
        } else if a == "--home" || a.starts_with("--home=") {
            args.home = Some(value_for("--home", a.strip_prefix("--home="), &mut i)?);
        } else if a == "--anonymous" {
            args.anonymous = true;
        } else if a == microprotocol::scratch::FLAG {
            args.scratch = Some(None);
        } else if let Some(name) = a.strip_prefix("--scratch=") {
            args.scratch = Some(Some(name.to_string()));
        } else if let Some(flag) = STARTING_FLAGS.iter().find(|f| a == **f || a.strip_prefix(**f).is_some_and(|rest| rest.starts_with('='))) {
            let value = value_for(flag, a.strip_prefix(&format!("{flag}=")), &mut i)?;
            if value.trim().is_empty() {
                return Err(usage_error(&format!("argument {flag}: expected a value")));
            }
            let value = if *flag == "--role" {
                role_kept(&value).ok_or_else(|| usage_error(&format!("argument --role: {:?} is no role's name: letters, digits, '-' and '_', \
                                                                       starting with a letter or digit, and not `default`", value.trim())))?
            } else {
                value
            };
            *match *flag {
                "--name" => &mut args.name,
                "--pin-provider" => &mut args.pin_provider,
                "--pin-model" => &mut args.pin_model,
                "--tier" => &mut args.tier,
                "--starter" => &mut args.starter,
                _ => &mut args.role,
            } = Some(value);
        } else if a == "--log-level" || a.starts_with("--log-level=") {
            let value = value_for("--log-level", a.strip_prefix("--log-level="), &mut i)?;
            if value.is_empty() {
                return Err(usage_error("argument --log-level: expected one argument"));
            }
            let level = microprotocol_log::resolve(Some(&value), None).map_err(|e| usage_error(&format!("argument --log-level: {e}")))?;
            args.log_level = Some(level);
        } else if a == "--export-env" {
            args.export_env = true;
        } else if a == "--check" {
            args.check = true;
        } else if a == "--safe-mode" {
            args.safe_mode = true;
        } else if a == "--file" || a.starts_with("--file=") {
            args.file = Some(value_for("--file", a.strip_prefix("--file="), &mut i)?);
        } else if a == "--view" || a.starts_with("--view=") {
            let value = value_for("--view", a.strip_prefix("--view="), &mut i)?;
            args.view = Some(crate::file_mode::parse_view(&value).map_err(|e| usage_error(&e))?);
        } else if a == "--provider-url" || a.starts_with("--provider-url=") {
            args.provider_url = Some(value_for("--provider-url", a.strip_prefix("--provider-url="), &mut i)?);
        } else if a == "-m" || a == "--model" || a.starts_with("--model=") || (a.starts_with("-m") && !a.starts_with("--") && a.len() > 2) {
            let inline = a.strip_prefix("--model=").or_else(|| a.strip_prefix("-m").filter(|v| !v.is_empty() && !a.starts_with("--")));
            args.model = Some(value_for("-m/--model", inline, &mut i)?);
        } else if a == "-p" || a == "--provider" || a.starts_with("--provider=") || (a.starts_with("-p") && a.len() > 2) {
            let inline = a.strip_prefix("--provider=").or_else(|| a.strip_prefix("-p").filter(|v| !v.is_empty() && !a.starts_with("--")));
            args.provider = Some(value_for("-p/--provider", inline, &mut i)?);
        } else {
            return Err(usage_error(&format!("unrecognized arguments: {a}")));
        }
        i += 1;
    }
    if args.provider_url.is_some() && !args.safe_mode {
        return Err(usage_error("--provider-url goes with --safe-mode"));
    }
    if args.provider_url.is_some() && args.model.is_none() {
        return Err(usage_error("--provider-url needs --model (the endpoint's model id)"));
    }
    if args.file.is_some() != args.view.is_some() {
        return Err(usage_error("--file and --view go together"));
    }
    if args.file.is_some() && args.anonymous {
        return Err(usage_error("--file needs a microspace: not with --anonymous"));
    }
    if args.starting() {
        if args.file.is_some() || args.scratch.is_some() {
            return Err(usage_error("--name, --pin-provider, --pin-model, --tier, --starter and --role make a new folder agent: not with --file or --scratch"));
        }
        match args.convo.as_deref() {
            None | Some("-") => args.convo = Some("-".into()),
            Some(other) => return Err(usage_error(&format!("--name, --pin-provider, --pin-model, --tier, --starter and --role make a new agent: no argument naming one to open ({other})"))),
        }
    }
    if let Some(name) = &mut args.scratch {
        if args.anonymous || args.file.is_some() {
            return Err(usage_error("--scratch makes a new agent in the scratch microspace: not with --anonymous or --file"));
        }
        // a new agent, always: the positional is its name
        match (name.is_some(), args.convo.take()) {
            (true, Some(convo)) => return Err(usage_error(&format!("unrecognized arguments: {convo}"))),
            (false, convo) => *name = convo,
            (true, None) => {}
        }
        if name.as_deref() == Some("-") {
            return Err(usage_error("--scratch makes a new agent: no argument naming one to open"));
        }
    }
    Ok(Some(args))
}

/// the process entry: run, then exit with the right code
pub fn main() {
    crate::start_phases::begin(); // a real start: its phases go to the session log at the first prompt
    crate::logging::init(); // at info, with no agent, until the config and the agent are known
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let code = match run_main(&argv) {
        Ok(code) => code,
        Err(Fatal::Code(c)) => c,
        Err(Fatal::Message(m)) => {
            say_fatal(&m);
            1
        }
    };
    crate::logging::stopped(code);
    std::process::exit(code);
}

fn run_main(argv: &[String]) -> Fallible<i32> {
    // a restart's handoff first (`--restart-from`), and its carried place before anything is spawned (it comes in a
    // pipe, not on the command line)
    let argv = &crate::restart::take_handoff(argv).map_err(|e| usage_error(&e))?;
    crate::restart::take_carried_place();
    crate::switch::take_env(); // read and cleared before anything is spawned, so no shell inherits it
    crate::shell_link::take_env(); // the shell link's fd: held close-on-exec, for the toolbox alone
    // a leading --init or --set-title is intercepted before any config loads:
    // both must work with no microspace and no global config
    match argv.first().map(String::as_str) {
        Some("--print-system-prompt") => {
            print!("{}", config::prompt_file::shipped_file());
            return Ok(0);
        }
        Some("--set-title") => {
            if argv.len() < 2 {
                return Err(Fatal::Message("usage: fx-microharness --set-title TEXT".into()));
            }
            osc::set_title_text(&argv[1..].join(" "));
            return Ok(0);
        }
        Some("--init") => {
            init::main(&argv[1..])?;
            return Ok(0);
        }
        Some("--print-defaults") => {
            print!("{}", config::tiers::shipped_defaults());
            return Ok(0);
        }
        // `--check --defaults FILE`: whether FILE would load as tier 1 (microskills' gate runs it on its own copy); no session, no config
        Some("--check") if argv.get(1).map(String::as_str) == Some("--defaults") => {
            return match &argv[2..] {
                [file] => match config::tiers::check_defaults_file(std::path::Path::new(file)) {
                    Ok(version) => {
                        println!("{file}: loads as tier 1 (header version {version})");
                        Ok(0)
                    }
                    Err(e) => Err(Fatal::Message(format!("error: {e}"))),
                },
                _ => Err(Fatal::Message("usage: fx-microharness --check --defaults FILE".into())),
            };
        }
        // `--reference --defaults FILE` builds from FILE (microskills' gate, 161401); bare `--reference` uses the built-in copy
        Some("--reference") if argv.get(1).map(String::as_str) == Some("--defaults") => {
            return match &argv[2..] {
                [file] => match config::tiers::reference_from_file(std::path::Path::new(file)) {
                    Ok(text) => {
                        print!("{text}");
                        Ok(0)
                    }
                    Err(e) => Err(Fatal::Message(format!("error: {e}"))),
                },
                _ => Err(Fatal::Message("usage: fx-microharness --reference [--defaults FILE]".into())),
            };
        }
        Some("--reference") => {
            // the config reference, made from the binary's built-in copy of the defaults
            print!("{}", config::tiers::reference());
            return Ok(0);
        }
        Some("--save-emergency") => {
            return match &argv[1..] {
                [] => crate::emergency::main(),
                _ => Err(Fatal::Message("usage: fx-microharness --save-emergency".into())),
            };
        }
        Some("--start-window") => {
            return match &argv[1..] {
                [] => crate::start_window::main(),
                _ => Err(Fatal::Message("usage: fx-microharness --start-window".into())),
            };
        }
        Some(flag @ ("--set-default-provider" | "--unset-default-provider")) => {
            return crate::default_provider::main(flag == "--unset-default-provider", &argv[1..]);
        }
        Some(flag @ ("--emergency-on" | "--emergency-off")) => return crate::emergency_provider::offline::main(flag == "--emergency-on", &argv[1..]),
        Some("--add-claude-account") => return crate::claude_account::add_main(&argv[1..]),
        Some("--claude-account") => return crate::claude_account::switch_main(&argv[1..]),
        Some("--claude-accounts") => return crate::claude_account::list_main(&argv[1..]),
        Some("--remove-claude-account") => return crate::claude_account::remove_main(&argv[1..]),
        Some("--delete-agent") => return crate::delete_convo::main(&argv[1..]),
        Some("--archive-agent") => return crate::archive_convo::main(&argv[1..]),
        Some("--sweep-archive") => return crate::sweep_archive::main(&argv[1..]),
        Some("--rename-agent") => return crate::rename_convo::main(&argv[1..]),
        Some("--new-agent-from-copy") => return crate::copy_convo::main(&argv[1..]),
        Some("--list-agents") => return crate::list_convos::main(&argv[1..]),
        Some("reminder-run") => return crate::reminder_run::main(&argv[1..]),
        Some("--list-tools") => return crate::list_tools::main(&argv[1..]),
        // the old names, still taken: the same commands, with a one-line note (not under --json: a caller parses
        // that stderr)
        Some(old @ ("--delete-convo" | "--list-convos")) => {
            let new = if old == "--delete-convo" { "--delete-agent" } else { "--list-agents" };
            if !argv.iter().any(|a| a == "--json") {
                eprintln!("fx-microharness: note: {old} is now {new}; the old name still works");
            }
            return if new == "--delete-agent" { crate::delete_convo::main(&argv[1..]) } else { crate::list_convos::main(&argv[1..]) };
        }
        Some("--check-data") => return crate::check_data::main(&argv[1..]),
        Some("--check-clashes") => return crate::check_clashes::main(&argv[1..]),
        Some("--prompt-hashes" | "--prompt-change") => return crate::prompt_change::main(argv),
        Some("--tool-budget") => return crate::tool_budget::main(&argv[1..]),
        Some("--usage") => {
            return match &argv[1..] {
                [] => Ok(cores::limits::report::main(false)),
                [json] if json == "--json" => Ok(cores::limits::report::main(true)),
                _ => Err(Fatal::Message("usage: fx-microharness --usage [--json]".into())),
            };
        }
        _ => {}
    }
    let Some(mut args) = parse_args(argv)? else { return Ok(0) };
    if let Some(name) = &args.scratch {
        open_scratch(name.as_deref())?;
        args.convo = Some("-".into());
    }
    microharness_config::anonymous::allow(args.anonymous);
    startup::require_microspace()?;
    startup::require_current_store()?;
    if let Some(dir) = &args.cwd {
        args.cwd = Some(crate::workdir::resolve_launch("--cwd", dir).map_err(|e| usage_error(&e))?);
    }
    if let Some(dir) = &args.home {
        args.home = Some(crate::workdir::resolve_launch("--home", dir).map_err(|e| usage_error(&e))?);
    }
    if let (Some(file), Some(view)) = (&args.file, args.view) {
        let root = std::path::PathBuf::from(microprotocol_util::locations::microspace_root());
        let path = crate::file_mode::relative_path(&root, file).map_err(|e| usage_error(&format!("argument --file: {e}")))?;
        // a file agent's package sits beside its file, so no file where the scan for packages doesn't look
        if microharness_config::anonymous::has_microspace() {
            if let Some(why) = microharness_convos::placement::refuse_file_agent(&root, &root.join(&path)) {
                return Err(usage_error(&format!("argument --file: {why}")));
            }
        }
        crate::file_mode::launch(path, view);
    }
    config::safe_mode::set(args.safe_mode.then(|| config::safe_mode::SafeArgs {
        provider_url: args.provider_url.clone(), model: args.provider_url.as_ref().and(args.model.clone()) }));
    // the tiers were renamed (docs/model-tiers.md): a config that names the old ones is renamed once, before anything reads it
    // (the data check below reads it, and refuses a tier no provider maps now; safe mode changes nothing)
    // (what it says comes with the start-up warnings)
    if !args.safe_mode {
        config::tier_names::migrate_configs();
    }
    // the data this session reads, in the current format or not at all: a finding refuses the start
    // (safe mode, the way out, reports it among its problems instead)
    let findings = crate::check_data::startup(&microprotocol_util::microspace_dotdir(), microharness_config::anonymous::active(), !args.safe_mode)
        .map_err(|e| Fatal::Message(format!("error: the data check failed: {e}")))?;
    if args.safe_mode {
        config::safe_mode::set_notes(crate::check_data::lines(&findings));
    } else {
        // one agent that does not read costs that agent, not the microspace: named on stderr, skipped
        let agents = microprotocol_util::microspace_dotdir().join(microharness_convos::store::AGENTS_DIR);
        let (findings, skipped) = crate::check_data::split_agent_findings(findings, &agents);
        for line in crate::check_data::skipped_lines(&skipped) {
            eprintln!("{line}");
            tracing::warn!(target: "data_check", "{}", line.trim_start_matches("fx-microharness: "));
        }
        if !findings.is_empty() {
            // the log keeps the first line of a multi-line message, so each refusal's whole reason is logged on its own
            for line in crate::check_data::lines(&findings) {
                tracing::error!(target: "data_check", "start refused: {}", line.replace('\n', " | "));
            }
            // the microspace's files don't read, and the text points at safe mode: a config failure to a starter
            return Err(refused_for(StartRefusal::BadConfig, crate::check_data::refusal(&findings)));
        }
    }
    crate::start_phases::mark("data-check");
    // a config refusal says, last, how to start anyway
    crate::load_config().map_err(|e| refused_for(StartRefusal::BadConfig, if args.safe_mode { e } else { config::safe_mode::hint(e) }))?;
    crate::logging::configure(args.log_level, config::cfg().conversation.log_level);
    crate::start_phases::mark("config");
    if let Some(fragment) = &args.provider {
        match config::inference::resolve_provider_name(fragment) {
            Some(resolved) => args.provider = Some(resolved),
            None => {
                let _ = usage_error(&format!("no provider matches '{fragment}' (unknown or ambiguous)")); // its text, the reason's code
                return Err(Fatal::Code(StartRefusal::BadProvider.exit_code().unwrap_or(2)));
            }
        }
    }
    config::inference::set_flag_provider(args.provider.clone()); // the launch flag outranks the conversation pin
    if args.provider_url.is_none() { // with the URL endpoint, --model is that endpoint's id, not a model of a provider
        config::inference::set_flag_model(args.model.clone());
    }
    refuse_starting_flags(&mut args)?;
    if args.check {
        crate::roles::set_check_role(args.role.as_deref()); // `--check --role R` reports as an agent with R would load (161731)
        return Ok(startup::check());
    }
    // what the levels' assets and OKs leave unsettled (a secret allow with no OK, a name at two levels, a server nothing OKs)
    // refuses the start, the way out being safe mode; `--check` above lists the same
    if !args.safe_mode && !config::cfg().refusals.is_empty() {
        return Err(refused_for(StartRefusal::BadConfig, config::safe_mode::hint(Fatal::Message(config::cfg().refusals.join("\n")))));
    }
    // a new agent's role is asked of before anything is made (a resumed agent's, once its conversation is open)
    refuse_role_clashes(args.role.as_deref(), args.safe_mode)?;
    startup::ensure_anonymous_dirs();
    startup::ensure_transfer_dir();
    if args.export_env {
        let lines = config::toolbox::to_exports(&config::cfg().toolbox.env);
        if !lines.is_empty() {
            println!("{}", lines.join("\n"));
        } else {
            println!();
        }
        return Ok(0);
    }
    // the session speaks the protocol from here on: the hello first, then the
    // startup work's notices as events --- nothing else reaches stdout
    // the proxy first, quietly: the hello names its ports (start_session says
    // what it found)
    // a session from here: `--check` and `--export-env` (on every direnv load) have returned, and log no start
    crate::logging::started(&config::cfg().config_files);
    tools::netproxy::launch(&config::cfg().toolbox.rules, &tools::netproxy::core_rules());
    crate::start_phases::mark("proxy-launch");
    let session = crate::ui::jsonl_mode::start();
    microharness_events::audit::enable(); // a real session writes the audit log; a test's never does, unless it points the log at its own directory
    match start_session(&args) {
        Ok(()) => {
            crate::audit::rules::record(); // a change to the sandbox rules since the last start, in the audit log
            let code = repl_jsonl();
            microharness_events::audit::flush_all_denials(); // what the sandbox refused in a call the end cut short
            crate::workdir::write_cwd_id(); // at sleep: the folder's names as they are now
            // before the core is stopped, which can take seconds: the client may kill this process soon after
            // it closes stdin, and a call left open must be closed (and the record synced) first
            crate::resume::repair_at_shutdown();
            cores::stop();
            Ok(session.finish(code))
        }
        Err(e) => {
            session.finish(0); // what the startup said goes out before the exit
            Err(e)
        }
    }
}

/// a launch that starts an agent for another one (`--name`, `--pin-provider`, `--pin-model`) fails here, before
/// anything is made, with text on stderr: a name reserved or taken (or its slug), a provider or a model that matches
/// nothing.
/// The pins are kept resolved, to be written once the conversation exists
fn refuse_starting_flags(args: &mut Args) -> Fallible<()> {
    if let Some(name) = &args.name {
        if microharness_convos::names::slug(name).is_empty() {
            return Err(Fatal::Message(format!("error: the name '{name}' slugifies to nothing")));
        }
        if conversation::is_reserved(name) {
            return Err(Fatal::Message(format!("error: the name '{}' is reserved (`/emergency-on all`, `/provider default`)", name.trim())));
        }
        if let Some(holder) = conversation::store().holder_of_name(name) {
            return Err(refused_for(StartRefusal::NameTaken, Fatal::Message(format!("error: the name '{name}' is taken by {holder}"))));
        }
    }
    let (provider, model) = providers::resolve_launch_pins(args.pin_provider.as_deref(), args.pin_model.as_deref())
        .map_err(|(reason, why)| refused_for(reason, Fatal::Message(format!("error: {why}"))))?;
    (args.pin_provider, args.pin_model) = (provider, model);
    if let Some(tier) = &args.tier {
        args.tier = Some(providers::resolve_launch_tier(tier).map_err(|why| Fatal::Message(format!("error: {why}")))?);
    }
    Ok(())
}

/// a start refused for its agent's role: a rule or skill of the role defined at a second place, as the levels' own
/// clashes refuse it (another role's clashes never do: 135630); safe mode starts past it
fn refuse_role_clashes(role: Option<&str>, safe_mode: bool) -> Fallible<()> {
    let refused = role.map(crate::roles::clashes).unwrap_or_default();
    if safe_mode || refused.is_empty() {
        return Ok(());
    }
    Err(refused_for(StartRefusal::BadConfig, config::safe_mode::hint(Fatal::Message(refused.join("\n")))))
}

/// what a new agent started for another one keeps (`--name` is its name, made under it): the pins in its
/// meta.json, the starter, the role and when it started in its agent.json
fn write_starting_keys(args: &Args) {
    use microharness_convos::meta::{ROLE_KEY, STARTED_KEY, STARTER_KEY};
    use microharness_convos::store::set_agent_field;
    providers::write_launch_pins(args.pin_provider.as_deref(), args.pin_model.as_deref());
    if let Some(tier) = &args.tier {
        providers::write_launch_tier(tier);
    }
    if args.starter.is_none() && args.role.is_none() {
        return;
    }
    let path = conversation::current_path();
    if let Some(starter) = &args.starter {
        let _ = set_agent_field(&path, STARTER_KEY, starter);
    }
    if let Some(role) = &args.role {
        let _ = set_agent_field(&path, ROLE_KEY, role);
    }
    let _ = set_agent_field(&path, STARTED_KEY, &microprotocol_util::clock::LocalTime::now().iso_seconds());
}

/// `--scratch [NAME]`: the one scratch microspace (made, with the scratch
/// macrospace, on first use) and launch in it, as if started there; the
/// session's new agent is its own
fn open_scratch(name: Option<&str>) -> Fallible<()> {
    use microprotocol::scratch;
    let folder = crate::scratch::open(&scratch::macrospace(), name)
        .map_err(|(reason, why)| Fatal::Message(format!("error: no scratch agent started ({reason}): {why}")))?;
    std::env::set_current_dir(&folder)
        .map_err(|e| Fatal::Message(format!("error: cannot enter {}: {e}", folder.display())))
}

/// a real session's startup: the conversation, the provider, the checks that
/// fail fast and the warnings, all before the first prompt
fn start_session(args: &Args) -> Fallible<()> {
    startup::sweep_transfer_dir(); // real starts only
    crate::old_session_yaml::tidy(); // the YAML session logs from before they were log lines
    let safe = config::cfg().safe_mode.as_ref();
    for (n, line) in safe.map(config::safe_mode::announcement).unwrap_or_default().into_iter().enumerate() {
        events::emit(Event::Notice { text: line, voice: Voice::Harness, blank_after: false, separate: n == 0,
                                     severity: Severity::Warning });
    }
    // a fallback provider stands: neither a pin nor the config's pick rebinds it
    let fallback = safe.is_some_and(|s| s.provider != config::safe_mode::Provider::Configured);
    if !fallback && (args.provider.is_some() || args.model.is_some()) {
        let provider = args.provider.clone().unwrap_or_else(config::inference::default_provider_name);
        providers::bind_flag(&provider)?;
    }
    startup::require_templates()?;
    startup::require_toolbox_features()?;
    crate::start_phases::mark("toolbox-features");
    // a config file that still names its table [conversation]: read, with a one-line note naming the file
    for text in config::tiers::legacy_table_notes() {
        events::emit(Event::Notice { text, voice: Voice::Harness, blank_after: false, separate: false, severity: Severity::Warning });
    }
    startup::print_warnings()?;
    startup::migrate_old_store();
    crate::start_phases::mark("warnings");
    let core_rules = tools::netproxy::core_rules();
    tools::netproxy::start(&config::cfg().toolbox.rules, &core_rules);
    tools::netproxy::warn_toolbox_provider_hosts(&config::cfg().toolbox.rules, &core_rules);
    crate::start_phases::mark("proxy");
    crate::restart::restore_harness();
    startup::fence_alone(); // before the first sandboxed process
    let restarted = if args.file.is_none() { crate::restart::convo_override() } else { None };
    if let Some(home) = &args.home {
        let root = std::path::PathBuf::from(microprotocol_util::locations::microspace_root());
        conversation::set_new_folder(microprotocol_util::workdir::resolve(&root, home)); // a new agent's package is made there
    }
    conversation::set_new_name(args.name.clone()); // a new agent is made under it, never `new-agent` renamed after
    let launched = conversation::launch(restarted.as_deref().or(args.convo.as_deref()));
    conversation::set_new_name(None); // a resumed agent made none: the name is not left for a later `/new-agent`
    launched?;
    crate::start_phases::mark("conversation");
    if let Some(Some(name)) = &args.scratch {
        // the scratch microspace's conversation is named as it is
        if let Err((text, severity)) = conversation::name_as(&conversation::current_path(), name) {
            events::emit(Event::Notice { text, voice: Voice::Harness, blank_after: false, separate: false, severity });
        }
    }
    if let Some(name) = &args.name {
        if let Err((text, severity)) = conversation::name_as(&conversation::current_path(), name) {
            events::emit(Event::Notice { text, voice: Voice::Harness, blank_after: false, separate: false, severity });
        }
    }
    if args.starting() && restarted.is_none() {
        write_starting_keys(args);
    }
    refuse_role_clashes(crate::roles::current().as_deref(), args.safe_mode)?;
    if let Some(cwd) = &args.cwd {
        crate::workdir::store(cwd); // the human asked for it now: it outranks a resumed one's
    }
    // with no `--file`, the package says what is attached (a lost agent's file gone: none)
    if !crate::file_mode::active() {
        crate::file_mode::attach_from_package(&conversation::current_path());
    }
    // a file session's conversation is about its file: the harness's flag is the truth
    crate::file_mode::pair_at_start(&conversation::current_path());
    crate::workdir::start_at_home(args.cwd.is_some()); // an agent starts at its home (a file session's: its file's directory)
    crate::workdir::write_cwd_id(); // a folder conversation's folder, for finding it again
    if !fallback {
        providers::apply()?;
    }
    system_prompt::rebuild();
    crate::start_phases::mark("system-prompt");
    conversation::sync_id();
    startup::warn_unknown_prompt_tokens();
    startup::warn_unknown_tab_title_tokens();
    replay();
    crate::start_phases::mark("replay");
    // a missing key doesn't stop the session: it says so (AFTER the
    // conversation pin applies), and `/provider` can still switch away
    if let Some(text) = config::inference::missing_key_notice() {
        events::emit(Event::Notice { text, voice: Voice::Harness, blank_after: false, separate: true, severity: Severity::Warning });
    }
    // from here on ^C cuts the current request or tool call short, not the process
    microprotocol_util::install_abort_handler(libc::SIGINT);
    Ok(())
}

/// a front end that did not watch the earlier sessions opens on this: the
/// "Resumed" notice, then the current segment's tail, capped and bracketed
/// (`history-begin` reason `start` ... `history-done`). From here on the
/// session's notices are recorded, starting with its `session` entry
fn replay() {
    let settings = &config::cfg().conversation;
    let (shown, omitted) = microprotocol::replay::replay(&record::entries(), settings.replay_entries, 0);
    if let Some(path) = record::segment_path().filter(|_| !shown.is_empty()) {
        let path = path.strip_prefix(&config::cfg().microspace).map(|p| p.to_path_buf()).unwrap_or(path);
        let left_out = if omitted > 0 { format!(", {omitted} earlier ones left out") } else { String::new() };
        events::emit(Event::Notice {
            text: format!("Resumed {} entries from {}{left_out}", shown.len(), microprotocol_util::pyfmt::repr_str(&path.to_string_lossy())),
            voice: Voice::Harness,
            blank_after: true, separate: true, severity: Severity::Info,
        });
    }
    conversation::replay::whole(ReplayReason::Start, "");
    record::start_recording();
    conversation::say_late_notices(); // what opening the agent had to say, now recorded
    cores::record_session();
    crate::restart::announce(&link::session_line(cores::current()));
}

/// the prompt loop, for every front end. `source` tags the session log's
/// human input (the client's lines say so). The return value is the exit
/// code.
/// what the third blank Enter prints for an agent set to stay awake, which it would otherwise have put to sleep (`away`)
const STAYS_AWAKE_NOTICE: &str = "[stays awake: /stay-awake-off to let it sleep]";

/// the current agent is set to stay awake (`/stay-awake`): its meta.json says so
fn stays_awake() -> bool {
    microharness_convos::meta::Meta::read(&conversation::current_path()).stay_awake()
}

fn repl(source: Option<&str>) -> i32 {
    let mut session = Session::default();
    let mut blank_enters = 0;
    // mail the last turn's end found waiting: the line that starts the next
    // turn in the prompt's place, and what the session has been told of
    let mut mail_line: Option<String> = None;
    let mut notified = crate::mail_check::Notified::default();
    // after a restart the agent asked for in the middle of a turn, with no harness to relaunch it: the line that
    // starts its next turn, in the prompt's place (a harness sends its own). Mail waiting at that start (the
    // `end_agent` check below) runs its turn first and this one after it: two turns with nobody typing, as intended
    let mut carry_on: Option<String> = crate::restart::take_carry_on();
    tools::set_slash_live(true);
    // a line the cold-resume gate was told to cancel, with its origin and reminder: a bare Enter sends it, a typed message replaces it, anything else leaves it
    let mut held: Option<HeldLine> = None;
    // lines the harness sent while the agent was limited (usage limit), with their origins and reminders: sent in order once it lifts
    let mut held_lines: std::collections::VecDeque<HeldLine> = std::collections::VecDeque::new();
    // the lines this session has taken: a session whose only line was a reminder's quiet call ends again
    let mut lines_taken = 0usize;

    loop {
        // its conversation deleted, under a harness that ends the session for
        // it: typed, or queued by a tool call and run as the turn ended
        if let Some(code) = slash_commands::ending() {
            return code;
        }
        if let Some(code) = crate::restart::restarting() {
            return code;
        }
        // `/agent X` or `/agent-new` passed its checks: the agent is handed to a new MICA
        if let Some(code) = crate::switch::switching() {
            return code;
        }
        // an agent another agent started asked to end (`end-agent`): a plain exit, unless mail
        // arrived since the call, which cancels the end and starts the next turn
        if let Some(code) = crate::end_agent::at_prompt(&mut mail_line, &mut notified, crate::mail_check::unread) {
            return code;
        }
        // the core for the conversation: started at the first prompt (one agent per
        // process: a switch hands the agent to a new MICA)
        if let Err(e) = link::ensure(&mut session) {
            events::emit(Event::Notice { text: format!("[core: {e}]"), voice: Voice::Harness, blank_after: false, separate: true, severity: Severity::Error, });
        }
        crate::start_phases::mark("core-spawn"); // the first time round only: `finish` below ends the start
        let away = blank_enters >= 3 && !stays_awake();
        crate::tools::pacing::set_away(away); // `set-pacing` is refused while away
        events::emit(Event::Title { activity: if away { Activity::Away } else { Activity::Idle }, step: None });
        // a `role` the agent called in its turn ran as the turn ended and ended it: nothing else starts the next turn, so
        // the restart's carry-on line does (113638); waiting mail goes first, as for a restart's
        if carry_on.is_none() && slash_commands::take_carry_on() {
            carry_on = Some(crate::restart::CARRY_ON.to_string());
        }
        // a held line is released once the limit has lifted, ahead of the prompt (mail and a carry-on go first); after a
        // provider move's lift, only once a line has come from the prompt (`limited::release_waits`)
        let release = releases_held(mail_line.is_some() || carry_on.is_some(), cores::limited::is_limited(), cores::limited::release_waits());
        let released = if release { held_lines.pop_front() } else { None };
        let from_mail = mail_line.is_some();
        // the line's origin is the harness's: no gate gives it one (`take_origin` below is for a line that came
        // from the prompt; every prompted line replaces whatever the last one left)
        let from_harness = !from_mail && (carry_on.is_some() || released.is_some());
        // a rename the client asked for mid-turn is applied here, as the loop comes round; and one it asks for
        // while the loop waits is applied at once (`rename`)
        crate::start_phases::finish("first-prompt");
        crate::rename::enter_prompt();
        // an install is coming (`prepare-cold`, 133819): compact while the cache is warm, before the wait, so a request
        // held through the turn is made as the turn ends; one that comes while the prompt waits wakes it (`Unpause`)
        cores::prepare_cold::run(&mut session);
        cores::prepare_cold::set_at_prompt(true);
        let prompted = match mail_line.take().or_else(|| carry_on.take()).or_else(|| released.as_ref().map(|(line, _, _)| line.clone())) {
            Some(line) => Input::Line(line),
            None => prompt_for_input(&session, source, cores::limited::deadline().or_else(|| cores::idle::due(&session.status))),
        };
        cores::prepare_cold::set_at_prompt(false);
        crate::rename::leave_prompt();
        // the asker of a sent command (`send-command`): a prompted `harness` line's `by` (None for MICA's own lines);
        // taken on every pass, so none outlives the line it came with
        let by = crate::agent_command::take_by().filter(|_| !from_mail && !from_harness);
        let user = match prompted {
            Input::Line(line) => Some(line),
            Input::End => None,
            Input::Pause => {
                // a front end's pause: away, as the third blank Enter goes
                // (the title at the loop's top says so); nothing is resent. An agent set to stay awake
                // (`/stay-awake`) ignores it
                if !stays_awake() {
                    blank_enters = blank_enters.max(3);
                }
                continue;
            }
            Input::Unpause => {
                // a front end's unpause: back from away (the title at the loop's top says idle, and the
                // prompt is asked again); nothing is filed, resent or started, and when not away it is the same
                // (a `prepare-cold` woke the prompt with one too: it is no unpause, and the loop's top makes it)
                if !cores::prepare_cold::pending() {
                    blank_enters = 0;
                }
                continue;
            }
            Input::Idle => {
                // limited, no harness to resume it, and the reset (plus a minute) has come: resend the cut turn
                // as a harness-started empty line; else the prompt cache is about to expire: compact while it
                // is warm, then prompt again (a line sent meanwhile answers that prompt)
                if cores::limited::retry_due() {
                    carry_on = Some(String::new());
                } else {
                    cores::idle::compact(&mut session);
                }
                continue;
            }
        };
        // an interrupt that arrived after the last turn or escape ended is
        // stale: it must not cancel this one (and the line is never dropped)
        microprotocol_util::take_abort();
        let sent = by.is_some() && user.as_deref().is_some_and(crate::agent_command::is_sent_command);
        if user.is_some() && !from_mail && !from_harness {
            cores::limited::prompted(sent); // a line from the prompt, not a sent command, lets the held lines go
        }
        blank_enters = next_blank_enters(blank_enters, user.as_deref(), from_harness, sent);
        if blank_enters >= 3 && stays_awake() {
            // the third blank Enter would have made the agent away: it stays awake, and says so
            blank_enters = 0;
            events::emit(Event::Notice { text: STAYS_AWAKE_NOTICE.into(), voice: Voice::Harness, blank_after: false, separate: false, severity: Severity::Info });
        }
        let Some(mut user) = user else { return 0 };
        lines_taken += 1;
        if !from_mail && !from_harness && !user.is_empty() {
            cores::limited::drop_resend(); // a line from the prompt wins over a lifted limit's cut turn
        }
        // where the line came from (None: typed)
        let mut origin = if from_mail {
            Some(ORIGIN_MAIL.to_string())
        } else if from_harness {
            Some(ORIGIN_HARNESS.to_string())
        } else {
            gates::take_origin()
        };
        // the reminder whose line this is (None: not a reminder's), kept beside the line as its origin is
        let mut reminder = if from_mail || from_harness { None } else { crate::tools::reminders::take_arrived() };
        if let Some((_, released_origin, released_reminder)) = released {
            (origin, reminder) = (released_origin, released_reminder);
        } else if cores::limited::holds(&user, origin.as_deref(), sent) {
            // limited: a line the harness sent waits (the prompt is asked again); the one a person types is the probe
            if !held_lines.iter().any(|(line, o, r)| *line == user && *o == origin && *r == reminder) {
                held_lines.push_back((user, origin, reminder));
            }
            events::emit(Event::Notice { text: "[usage limit: a line the harness sent is held until the limit lifts]".into(), voice: Voice::Harness,
                                         blank_after: false, separate: true, severity: Severity::Info });
            continue;
        }
        // the line the cold-resume gate cancelled stays held across commands, `$` lines and the harness's own lines:
        // a bare typed Enter sends it (the human pressed Enter, so the gate counts it as typed), and a typed message
        // replaces it
        let typed = !from_mail && !from_harness;
        let mut attended = origin.as_deref().is_none_or(str::is_empty);
        match held_step(&mut held, typed, &user) {
            Held::Restored(line, held_origin, held_reminder) => {
                (user, origin, reminder) = (line, held_origin, held_reminder);
                attended = true;
            }
            Held::Replaced(dropped) => {
                events::emit(Event::Notice { text: "[the kept line is replaced by this one]".into(), voice: Voice::Harness,
                                             blank_after: false, separate: true, severity: Severity::Info });
                let _ = crate::tools::reminders::ran_without_turn(dropped); // it was said, and the user chose to drop it
            }
            Held::Kept => {}
        }
        // the reminder's id, kept for the usage line's `trigger_id`: a waking reminder's `reminder` is cleared below
        let reminder_id = reminder.clone();
        // a reminder that holds a call runs it here, before any model turn, through the gate that asks as it does for the
        // agent's own call (D2): a quiet run starts no turn, and any other becomes the turn's line
        if let Some(id) = reminder.clone() {
            use crate::tools::reminders::call::{self, InSession};
            match call::in_session(&id) {
                InSession::NotACall => {}
                InSession::Quiet => {
                    reminder = None; // marked ran, as its call started
                    // started only for this: no turn yet, nothing else queued
                    if lines_taken == 1 && crate::tools::reminders::turns() == 0 && mail_line.is_none() && carry_on.is_none()
                        && held.is_none() && held_lines.is_empty() {
                        crate::end_agent::end_quietly();
                    }
                    continue;
                }
                InSession::Wake(text) => {
                    (user, reminder) = (text, None);
                }
            }
        }
        // a command (a slash command, a bare quit, a `$` line) runs only from a line the user typed, a sent command or the
        // emergency line; any other goes to the AI as text, so no line an agent wrote skips a y/N (164646)
        let may_run = may_command(origin.as_deref(), sent, &user);
        if !may_run && looks_like_command(&user) {
            let from = origin.as_deref().unwrap_or_default();
            events::emit(Event::Notice { text: format!("[a command in a line from {from} is not run: it goes to the AI as text]"),
                                         voice: Voice::Harness, blank_after: false, separate: true, severity: Severity::Warning });
        }
        // the user's own line (no origin, no reminder, not a sent command): the `declare-red-alert` tool may fire in its turn, and a
        // Red Alert line in any form (`/red`, `red alert`) is taken here, before the commands resolve (093434); under a hub
        // the hub took it already
        let human_typed = crate::red_alert::is_human_typed(origin.as_deref(), reminder_id.as_deref(), sent);
        crate::red_alert::line_began(human_typed);
        if human_typed {
            if let Some(line) = microprotocol::red_alert::parse_line(&user) {
                let text = crate::red_alert::slash(&line);
                let severity = if text.starts_with("[ERROR") { Severity::Error } else { Severity::Info };
                events::emit(Event::Notice { text, voice: Voice::Harness, blank_after: false, separate: true, severity });
                continue;
            }
        }
        if may_run && BARE_QUIT.contains(&user.trim()) {
            user = format!("/{}", user.trim());
        }
        let command = may_run && slash_commands::is_command(&user);
        if sent && origin.as_deref() == Some(ORIGIN_HARNESS) {
            crate::agent_command::announce(&user, by.as_deref().unwrap_or_default()); // says who sent it, then it runs as typed
        }
        if command && slash_commands::handle(&user, &mut session) {
            return 0; // a quit synonym
        }
        if may_run && user.trim() == "$$" {
            shell(""); // the usage line: there is nothing to file
        } else if let Some(rest) = user.strip_prefix("$$").filter(|_| may_run) {
            sessionlog::log("shell-escape", json!({"bytes": rest.trim().len(), "shared": true}));
            match gates::shell(rest.trim(), true) {
                Ok(transcript) => {
                    record_shell(&transcript, true);
                    link::append(&microprotocol::context::shell_text(&transcript.command, &transcript.output, i64::from(transcript.code),
                                                                         config::MAX_TOOL_RESULT_CHARS), &mut session);
                    let exit_note = if transcript.code != 0 { format!(" (exit code {})", transcript.code) } else { String::new() };
                    events::emit(Event::Notice {
                        text: format!("[added to the agent's conversation{exit_note} --- it goes with your next message; press Enter to send it alone]"),
                        voice: Voice::Harness, blank_after: false, separate: true, severity: Severity::Info, });
                }
                // the front end can't run it (the notice said so): nothing to file
                Err(GateEnd::Eof) => {}
                Err(GateEnd::Interrupted) => break 130, // ^C at the child
            }
        } else if let Some(rest) = user.strip_prefix('$').filter(|_| may_run) {
            shell(rest.trim());
        } else if user.is_empty() && session.status.resendable {
            cores::limited::drop_resend(); // the core resends its own cut turn
            let _trigger = cores::usage_line::turn(cores::usage_line::trigger_of(origin.as_deref(), true), None);
            if cores::cold::gate(&mut session, attended) == cores::cold::Action::Send {
                let end = link::resend(&mut session);
                mail_line = crate::mail_check::followup(end, &mut notified);
            } else {
                cancelled(false);
            }
        } else if user.is_empty() {
            // the core has nothing to resend: a turn a limit cut goes again as a real submit, on the account active now
            // (the turn's start sends it); a harness's empty line never goes nowhere without a word
            match cores::limited::retry(typed) {
                cores::limited::Retry::Submit(line, cut_origin) => {
                    let _trigger = cores::usage_line::turn(cores::usage_line::trigger_of(origin.as_deref(), true), None);
                    if cores::cold::gate(&mut session, attended) == cores::cold::Action::Send {
                        sessionlog::log("limit-resubmit", json!({"conversation": conversation::file_name(&conversation::current_path())}));
                        // the record keeps the cut turn's line, so the line is there twice: accepted, as a fresh core
                        // has no cut turn to replay, and the model sees the prompt that was never answered, again
                        let end = link::submit_from(&line, cut_origin.as_deref(), &mut session);
                        mail_line = crate::mail_check::followup(end, &mut notified);
                    } else {
                        // the cut turn's start marked its reminder ran; a kept reminder's line it replaces is marked now
                        let _ = crate::tools::reminders::ran_without_turn(hold(&mut held, (line, cut_origin, None)));
                        cancelled(true);
                    }
                }
                cores::limited::Retry::Holds(text) => {
                    events::emit(Event::Notice { text, voice: Voice::Harness, blank_after: false, separate: true, severity: Severity::Info })
                }
                cores::limited::Retry::Nothing if !typed => events::emit(Event::Notice {
                    text: "[the harness's empty line: the core has nothing to resend, so nothing is sent]".into(), voice: Voice::Harness,
                    blank_after: false, separate: true, severity: Severity::Info }),
                cores::limited::Retry::Nothing => {} // a bare Enter, with nothing cut
            }
        } else if !command {
            // the prompt cache is cold and the context large: the gate asks before the first request
            let _trigger = cores::usage_line::turn(cores::usage_line::trigger_of(origin.as_deref(), user.is_empty()), reminder_id.clone());
            if cores::cold::gate(&mut session, attended) == cores::cold::Action::Send {
                crate::tools::reminders::for_turn(reminder.take()); // marked ran at the turn's start
                let end = link::submit_from(&user, origin.as_deref(), &mut session);
                mail_line = crate::mail_check::followup(end, &mut notified);
            } else {
                let _ = crate::tools::reminders::ran_without_turn(hold(&mut held, (user, origin, reminder.take())));
                cancelled(true);
            }
        }
        // a reminder's line that started no turn and is not held (never a command now: an empty one): it was said, so it moves on
        let _ = crate::tools::reminders::ran_without_turn(reminder.take());
    }
}

/// the count of blank Enters in a row (three make the agent away) after `user`: the harness's own empty line (MICA's
/// retry after a limit, a macro harness's probe) is nobody's Enter, and a command another agent sent (`sent`) wakes
/// nobody, so neither moves it
fn next_blank_enters(blank_enters: usize, user: Option<&str>, from_harness: bool, sent: bool) -> usize {
    match user {
        Some("") if from_harness => blank_enters,
        Some("") => blank_enters + 1,
        Some(_) if sent => blank_enters,
        _ => 0,
    }
}

/// whether a held line goes now: not while mail or a carry-on is queued (they go first), nor while limited, nor after
/// a provider move's lift until a line has come from the prompt (`waits`), so the move starts no turn
fn releases_held(queued: bool, limited: bool, waits: bool) -> bool {
    !queued && !limited && !waits
}

/// a line held back, its origin (None: typed) and the reminder whose line it is (None: not a reminder's)
type HeldLine = (String, Option<String>, Option<String>);

/// keep `line` as the one the cold-resume gate cancelled; the reminder of a kept line it replaces comes back, to be
/// marked ran
fn hold(held: &mut Option<HeldLine>, line: HeldLine) -> Option<String> {
    held.replace(line).and_then(|(_, _, dropped)| dropped)
}

/// what a line at the prompt does to the line the cold-resume gate cancelled
#[derive(Debug, PartialEq, Eq)]
enum Held {
    /// a bare typed Enter: the kept line (and its origin and reminder) is taken back to be sent
    Restored(String, Option<String>, Option<String>),
    /// a typed message: the kept line is dropped for it (with the reminder it was, to be marked ran)
    Replaced(Option<String>),
    /// anything else (a command, a `$` line, a line the harness started), or nothing kept: as it was
    Kept,
}

/// whether a line may run as a command: a typed line (no origin), or a `harness` line that is a sent command or the
/// emergency line; a reminder's, a starter's, mail's, a bare `harness` line or an unknown origin's may not
fn may_command(origin: Option<&str>, sent: bool, user: &str) -> bool {
    match origin {
        None | Some("") => true,
        Some(ORIGIN_HARNESS) => sent || cores::limited::is_emergency_command(user),
        Some(_) => false,
    }
}

/// a line that would run as a command if its origin let it: a slash command, a bare quit, or a `$` line
fn looks_like_command(user: &str) -> bool {
    slash_commands::is_command(user) || user.starts_with('$') || BARE_QUIT.contains(&user.trim())
}

fn held_step(held: &mut Option<HeldLine>, typed: bool, user: &str) -> Held {
    if !typed || held.is_none() {
        return Held::Kept;
    }
    if user.is_empty() {
        return held.take().map_or(Held::Kept, |(line, origin, reminder)| Held::Restored(line, origin, reminder));
    }
    if looks_like_command(user) {
        return Held::Kept;
    }
    held.take().map_or(Held::Kept, |(_, _, reminder)| Held::Replaced(reminder))
}

/// the cold-resume gate said Cancel: nothing was sent. The line is held (a bare Enter sends it, and meets the gate again)
fn cancelled(held: bool) {
    let more = if held { "; the line is kept: press Enter to send it" } else { "" };
    events::emit(Event::Notice { text: format!("[cancelled: nothing was sent{more}]"), voice: Voice::Harness, blank_after: false, separate: true,
                                 severity: Severity::Info });
}

/// the protocol session's loop: the shared one, the client's lines tagged as
/// its. EOF on stdin ends it wherever it is --- at the prompt, at a gate, or
/// mid-turn
pub fn repl_jsonl() -> i32 {
    repl(Some("jsonl"))
}

/// what one prompt gave
enum Input {
    Line(String),
    /// quit, ctrl-C or EOF at the gate
    End,
    /// its deadline passed with nothing sent: compact while idle
    Idle,
    /// the front end said `pause`: go away, resend nothing
    Pause,
    /// the front end said `unpause`: back from away, start nothing
    Unpause,
}

/// one prompt: the gate (a `>>` block arrives whole --- assembling it is the
/// front end's editing), until `deadline` if there is one
fn prompt_for_input(session: &Session, source: Option<&str>, deadline: Option<std::time::Instant>) -> Input {
    let percent = session.status.percent;
    let id = conversation::display_name(&conversation::current_path());
    let label = config::inference::provider().name;
    match gates::prompt(percent, &id, &label, deadline) {
        Ok(Prompted::Line(line)) => {
            if !line.is_empty() {
                let mut entry = match source {
                    Some(source) => json!({"bytes": line.len(), "source": source}),
                    None => json!({"bytes": line.len()}),
                };
                if let Some(origin) = gates::peek_origin() {
                    entry["origin"] = json!(origin);
                }
                sessionlog::log("human-input", entry);
            }
            Input::Line(line)
        }
        Ok(Prompted::Idle) => Input::Idle,
        Ok(Prompted::Pause) => Input::Pause,
        Ok(Prompted::Unpause) => Input::Unpause,
        Ok(Prompted::Quit | Prompted::Decision(_) | Prompted::Answer(_) | Prompted::ShellOut(_))
        | Err(GateEnd::Interrupted | GateEnd::Eof) => {
            slash_commands::say_bye(); // ctrl-D at the gate: quit, like EOF on a shell
            Input::End
        }
    }
}

/// `$command`: the human's own shell, run by the front end (the `shell`
/// gate); nothing reaches the conversation. The core logs and dispatches,
/// and never runs it itself.
fn shell(command: &str) -> i32 {
    if command.is_empty() {
        match gates::shell(command, false) {
            Ok(out) => return out.code,
            Err(GateEnd::Interrupted | GateEnd::Eof) => return 130,
        }
    }
    sessionlog::log("shell-escape", json!({"bytes": command.len()}));
    match gates::shell(command, false) {
        Ok(out) => {
            record_shell(&out, false);
            out.code
        }
        Err(GateEnd::Interrupted | GateEnd::Eof) => 130,
    }
}

/// a `$`/`$$` run goes into the record as the human saw it: colours stripped,
/// cut like a tool result; then fsynced
fn record_shell(out: &events::ShellOut, shared: bool) {
    let output = microprotocol_util::spawn::truncate_result(&microprotocol::context::strip_ansi(&out.output));
    let filed = record::record(&microprotocol::entry::Body::Shell { command: out.command.clone(), output, code: i64::from(out.code), shared });
    if shared {
        conversation::replay::live(filed); // a bare `$` run is the human's alone: no live entry
    }
    record::sync();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sv(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    fn kept() -> Option<HeldLine> {
        Some(("send the report".to_string(), Some("harness".to_string()), Some("r1".to_string())))
    }

    #[test]
    fn a_cancelled_line_survives_commands_escapes_and_the_harness_s_lines() {
        for (typed, user) in [(true, "/compact-agent"), (true, "/help"), (true, "$ ls"), (true, "$$ ls"), (true, "exit"), (false, ""), (false, "a mail nudge")] {
            let mut held = kept();
            assert_eq!(held_step(&mut held, typed, user), Held::Kept, "{typed} {user:?}");
            assert_eq!(held, kept(), "{typed} {user:?}");
        }
    }

    #[test]
    fn a_sent_command_leaves_an_away_agent_away() {
        assert_eq!(next_blank_enters(3, Some("/model opus"), false, true), 3, "a sent command wakes nobody");
        assert_eq!(next_blank_enters(3, Some("/model opus"), false, false), 0, "a typed one does");
        assert_eq!(next_blank_enters(3, Some(""), true, false), 3, "the harness's empty line");
        assert_eq!(next_blank_enters(2, Some(""), false, false), 3, "a bare Enter counts");
    }

    #[test]
    fn a_held_line_waits_after_a_provider_move_s_lift() {
        assert!(releases_held(false, false, false), "lifted: it goes");
        assert!(!releases_held(false, false, true), "a provider move's lift: it waits for a line from the prompt");
        assert!(!releases_held(false, true, false), "still limited");
        assert!(!releases_held(true, false, false), "mail or a carry-on goes first");
    }

    #[test]
    fn a_bare_typed_enter_takes_the_cancelled_line_back_once() {
        let mut held = kept();
        assert_eq!(held_step(&mut held, true, ""), Held::Restored("send the report".into(), Some("harness".into()), Some("r1".into())));
        assert_eq!(held, None);
        assert_eq!(held_step(&mut held, true, ""), Held::Kept, "nothing more to restore");
    }

    #[test]
    fn a_typed_message_replaces_the_cancelled_line() {
        let mut held = kept();
        assert_eq!(held_step(&mut held, true, "something else"), Held::Replaced(Some("r1".into())), "with its reminder, to mark ran");
        assert_eq!(held, None);
        assert_eq!(held_step(&mut held, true, "again"), Held::Kept, "nothing to replace");
        // the sequence of the design: cancel, a command, then Enter sends the line
        let mut held = kept();
        assert_eq!(held_step(&mut held, true, "/compact-agent"), Held::Kept);
        assert!(matches!(held_step(&mut held, true, ""), Held::Restored(..)));
    }

    #[test]
    fn a_line_held_over_a_kept_reminders_line_gives_back_its_reminder() {
        let mut held = kept();
        assert_eq!(hold(&mut held, ("next".into(), None, None)), Some("r1".into()), "to mark ran");
        assert_eq!(held, Some(("next".into(), None, None)));
        assert_eq!(hold(&mut held, ("again".into(), None, Some("r2".into()))), None, "the line it replaced was no reminder's");
        assert_eq!(hold(&mut None, ("first".into(), None, None)), None);
    }

    #[test]
    fn arguments() {
        let a = parse_args(&sv(&["-p", "anth", "convo"])).unwrap().unwrap();
        assert_eq!((a.provider.as_deref(), a.convo.as_deref()), (Some("anth"), Some("convo")));
        let a = parse_args(&sv(&["--provider=x", "-"])).unwrap().unwrap();
        assert_eq!((a.provider.as_deref(), a.convo.as_deref()), (Some("x"), Some("-")));
        let a = parse_args(&sv(&["-pglm", "--check"])).unwrap().unwrap();
        assert_eq!(a.provider.as_deref(), Some("glm"));
        assert!(a.check);
        assert_eq!(parse_args(&sv(&["--bogus"])).err(), Some(Fatal::Code(2)));
        assert_eq!(parse_args(&sv(&["a", "b"])).err(), Some(Fatal::Code(2)));
    }

    #[test]
    fn cwd_and_removed_core_flags() {
        assert_eq!(parse_args(&sv(&["--core", "claude"])).err(), Some(Fatal::Code(2)), "--core is gone");
        assert_eq!(parse_args(&sv(&["--cwd", "c4"])).unwrap().unwrap().cwd.as_deref(), Some("c4"));
        assert_eq!(parse_args(&sv(&["--cwd=a b"])).unwrap().unwrap().cwd.as_deref(), Some("a b"));
        assert_eq!(parse_args(&sv(&["--cwd"])).err(), Some(Fatal::Code(2)));
    }

    #[test]
    fn the_home_flag_takes_a_directory_and_is_not_a_starting_flag() {
        assert_eq!(parse_args(&sv(&["--home", "tools/fx-x"])).unwrap().unwrap().home.as_deref(), Some("tools/fx-x"));
        assert_eq!(parse_args(&sv(&["--home=a b"])).unwrap().unwrap().home.as_deref(), Some("a b"));
        assert_eq!(parse_args(&sv(&["--home"])).err(), Some(Fatal::Code(2)));
        // it goes with a resume as well as a new agent: it makes no agent by itself
        let a = parse_args(&sv(&["--home", "docs"])).unwrap().unwrap();
        assert!(!a.starting() && a.convo.is_none());
        assert!(HELP.contains("--home DIR") && USAGE.contains("[--home DIR]"));
    }


    fn parsed(a: &[&str]) -> Args {
        parse_args(&sv(a)).unwrap().unwrap()
    }

    #[test]
    fn bare_quit_words_documented_pairwise() {
        // each bare word names its slash command exactly, so the rewrite is faithful
        assert!(BARE_QUIT.iter().all(|word| slash_commands::COMMANDS.contains(word)));
    }

    #[test]
    fn only_a_typed_line_a_sent_command_or_the_emergency_line_may_run_a_command() {
        assert!(may_command(None, false, "/provider x"), "typed");
        assert!(may_command(Some(""), false, "/provider x"), "typed, an empty origin");
        assert!(may_command(Some(ORIGIN_HARNESS), true, "/provider x"), "sent");
        assert!(may_command(Some(ORIGIN_HARNESS), false, "/emergency-on"), "the emergency line");
        assert!(!may_command(Some(ORIGIN_HARNESS), false, "/provider x"), "a harness line with no by");
        for origin in ["schedule", "agent", ORIGIN_MAIL, "unknown"] {
            assert!(!may_command(Some(origin), false, "/provider x"), "{origin}");
            assert!(!may_command(Some(origin), true, "/provider x"), "{origin}: only harness marks a sent command");
            assert!(!may_command(Some(origin), false, "/emergency-on"), "{origin}: only harness sends the emergency line");
        }
        assert!(["/provider x", "quit", " exit ", "$ ls", "$$"].iter().all(|l| looks_like_command(l)));
        assert!(!["hello", "/usr/bin/env", ""].iter().any(|l| looks_like_command(l)));
    }

    #[test]
    fn option_spellings() {
        let a = parsed(&["--export-env", "--provider", "glm"]);
        assert_eq!((a.provider.as_deref(), a.export_env, a.check), (Some("glm"), true, false));
        let a = parsed(&["-pglm", "-"]); // '-' is a value, not a flag
        assert_eq!(a.provider.as_deref(), Some("glm"));
        assert_eq!(parsed(&[]).convo, None);
    }

    #[test]
    fn double_dash_ends_options() {
        let a = parsed(&["--", "--check"]);
        assert_eq!((a.convo.as_deref(), a.check), (Some("--check"), false));
        assert_eq!(parse_args(&sv(&["--", "a", "b"])).err(), Some(Fatal::Code(2)));
    }

    #[test]
    fn safe_mode_flags() {
        let a = parsed(&["--safe-mode"]);
        assert!(a.safe_mode && a.provider_url.is_none() && a.model.is_none());
        let a = parsed(&["--safe-mode", "--provider-url", "http://localhost:11434/v1/chat/completions", "--model=qwen3"]);
        assert_eq!((a.provider_url.as_deref(), a.model.as_deref()),
                   (Some("http://localhost:11434/v1/chat/completions"), Some("qwen3")));
        // the URL only with --safe-mode, and only with a model
        for args in [&["--provider-url", "u", "--model", "m"][..], &["--safe-mode", "--provider-url", "u"],
                     &["--safe-mode", "--model"], &["-m"]] {
            assert_eq!(parse_args(&sv(args)).err(), Some(Fatal::Code(2)), "{args:?}");
        }
        // a model alone is the --model of any launch: a model of the resolved provider
        for (args, want) in [(&["--model", "opus"][..], "opus"), (&["-m", "opus"], "opus"), (&["-mopus"], "opus"),
                             (&["--model=a/b", "--safe-mode"], "a/b")] {
            assert_eq!(parsed(args).model.as_deref(), Some(want), "{args:?}");
        }
        assert!(HELP.contains("--safe-mode") && USAGE.contains("--safe-mode"));
    }

    #[test]
    fn missing_values_are_usage_errors() {
        for args in [&["-p"][..], &["--provider"], &["-p", "-c"]] {
            assert_eq!(parse_args(&sv(args)).err(), Some(Fatal::Code(2)), "{args:?}");
        }
    }

    #[test]
    fn help_and_version_end_parsing() {
        for flag in ["-h", "--help", "-V", "-v", "--version"] {
            assert!(parse_args(&sv(&[flag, "--bogus"])).unwrap().is_none(), "{flag}");
        }
        assert!(HELP.contains("--init USER|MICROSPACE|ALL") && USAGE.starts_with("usage: fx-microharness"));
    }

    #[test]
    fn set_title_and_init_are_intercepted_first() {
        // only as the FIRST argument: elsewhere they are unknown flags
        assert_eq!(run_main(&sv(&["--set-title"])).err(), Some(Fatal::Message("usage: fx-microharness --set-title TEXT".into())));
        assert_eq!(run_main(&sv(&["--init", "nowhere"])).err(), Some(Fatal::Code(2)));
        assert_eq!(run_main(&sv(&["--check", "--init"])).err(), Some(Fatal::Code(2)));
        assert_eq!(run_main(&sv(&["--version"])).ok(), Some(0));
        assert_eq!(run_main(&sv(&["--print-defaults"])).ok(), Some(0));
    }

    #[test]
    fn the_removed_config_flags_are_unknown() {
        for flag in ["--config-split", "--apply"] {
            assert_eq!(parse_args(&sv(&[flag])).err(), Some(Fatal::Code(2)), "{flag}");
        }
        assert!(HELP.contains("--print-defaults") && !HELP.contains("--config-split") && !HELP.contains("--migrate-config"));
    }

    #[test]
    fn file_mode_flags() {
        use microprotocol::file_session::View;
        let a = parsed(&["--file", "docs/notes.md", "--view", "editor", "2026-11-13-231500+1100"]);
        assert_eq!((a.file.as_deref(), a.view, a.convo.as_deref()),
                   (Some("docs/notes.md"), Some(View::Editor), Some("2026-11-13-231500+1100")));
        let a = parsed(&["--file=docs/c1.svg", "--view=viewer", "-"]);
        assert_eq!((a.file.as_deref(), a.view, a.convo.as_deref()), (Some("docs/c1.svg"), Some(View::Viewer), Some("-")));
        for bad in [&["--file", "x.md"][..], &["--view", "editor"], &["--file", "x.md", "--view", "terminal"],
                    &["--file", "x.md", "--view", "editor", "--anonymous"]] {
            assert_eq!(parse_args(&sv(bad)).err(), Some(Fatal::Code(2)), "{bad:?}");
        }
        assert!(HELP.contains("--file PATH") && USAGE.contains("--file PATH --view VIEW"));
    }

    #[test]
    fn scratch_flag() {
        let a = parsed(&["--scratch"]);
        assert_eq!((a.scratch, a.convo), (Some(None), None));
        // the positional is the scratch name, never a conversation
        let a = parsed(&["--scratch", "Trip plans, 2027"]);
        assert_eq!((a.scratch, a.convo), (Some(Some("Trip plans, 2027".to_string())), None));
        let a = parsed(&["My notes", "--scratch", "-p", "glm"]);
        assert_eq!((a.scratch, a.provider.as_deref()), (Some(Some("My notes".to_string())), Some("glm")));
        assert_eq!(parsed(&["--scratch=x"]).scratch, Some(Some("x".to_string())));
        for bad in [&["--scratch", "--anonymous"][..], &["--scratch", "--file", "x.md", "--view", "editor"],
                    &["--scratch", "-"], &["--scratch=x", "convo"]] {
            assert_eq!(parse_args(&sv(bad)).err(), Some(Fatal::Code(2)), "{bad:?}");
        }
        assert!(HELP.contains("--scratch [NAME]") && USAGE.contains("--scratch [NAME]"));
    }

    #[test]
    fn the_log_level_flag_takes_a_level_and_refuses_an_unknown_one() {
        use microprotocol_log::Level;
        assert_eq!(parsed(&[]).log_level, None);
        assert_eq!(parsed(&["--log-level", "debug"]).log_level, Some(Level::Debug));
        assert_eq!(parsed(&["--log-level=warning", "-"]).log_level, Some(Level::Warning));
        for bad in [&["--log-level"][..], &["--log-level", "loud"], &["--log-level="]] {
            assert_eq!(parse_args(&sv(bad)).err(), Some(Fatal::Code(2)), "{bad:?}");
        }
        assert!(HELP.contains("--log-level LEVEL") && USAGE.contains("[--log-level LEVEL]"));
    }

    #[test]
    fn the_flags_that_start_an_agent_for_another() {
        let a = parsed(&["--name", "Rev One", "--pin-provider", "glm", "--pin-model=big", "--starter", "arch/20261119-141516",
                         "--role", "review", "-"]);
        assert_eq!((a.name.as_deref(), a.pin_provider.as_deref(), a.pin_model.as_deref()), (Some("Rev One"), Some("glm"), Some("big")));
        assert_eq!((a.starter.as_deref(), a.role.as_deref(), a.convo.as_deref()), (Some("arch/20261119-141516"), Some("review"), Some("-")));
        assert!(a.starting());
        // they make a new agent, with or without the '-'
        assert_eq!(parsed(&["--name=x"]).convo.as_deref(), Some("-"));
        // any role's name is kept, in lower case (135630); one that is no folder's name, or `default`, is a usage error
        assert_eq!(parsed(&["--role", " Coding "]).role.as_deref(), Some("coding"));
        assert_eq!(parsed(&["--role=design-reviewer"]).role.as_deref(), Some("design-reviewer"));
        for bad in [&["--role", ".."][..], &["--role", "a/b"], &["--role=-x"], &["--role", "Default"]] {
            assert_eq!(parse_args(&sv(bad)).err(), Some(Fatal::Code(2)), "{bad:?}");
        }
        assert!(!parsed(&["-p", "x"]).starting());
        for bad in [&["--name"][..], &["--name", ""], &["--role"], &["--starter", "  "], &["--name", "x", "some-agent"],
                    &["--name", "x", "--scratch"], &["--role", "review", "--file", "x.md", "--view", "editor"]] {
            assert_eq!(parse_args(&sv(bad)).err(), Some(Fatal::Code(2)), "{bad:?}");
        }
        // a tier starts a new agent too, and the switch is a command of its own, listed in the help
        let a = parsed(&["--tier=large"]);
        assert_eq!((a.tier.as_deref(), a.convo.as_deref(), a.starting()), (Some("large"), Some("-"), true));
        assert_eq!(parse_args(&sv(&["--tier", " "])).err(), Some(Fatal::Code(2)));
        assert!(HELP.contains("--set-default-provider NAME [--macrospace DIR]") && USAGE.contains("--set-default-provider NAME [--macrospace DIR]"));
        assert!(HELP.contains("--unset-default-provider [--macrospace DIR]") && USAGE.contains("--unset-default-provider [--macrospace DIR]"));
        assert!(HELP.contains("--emergency-on|--emergency-off --agent TARGET") && USAGE.contains("--emergency-on|--emergency-off --agent TARGET"));
        for flag in ["--add-claude-account NAME", "--claude-account NAME", "--claude-accounts [--json]", "--remove-claude-account NAME"] {
            assert!(HELP.contains(flag) && USAGE.contains(flag), "{flag}");
        }
        for flag in ["--name NAME", "--pin-provider NAME", "--pin-model MODEL", "--tier TIER", "--starter STARTER", "--role ROLE"] {
            assert!(HELP.contains(flag) && USAGE.contains(flag), "{flag}");
        }
    }

    #[test]
    fn a_role_is_kept_as_any_name() {
        for (text, kept) in [("coding", Some("coding")), (" janitor ", Some("janitor")), ("lead_arch2", Some("lead_arch2")),
                             ("Lead-Arch", Some("lead-arch")), ("", None), ("..", None), ("a b", None), ("x/y", None),
                             ("default", None)] {
            assert_eq!(role_kept(text).as_deref(), kept, "{text:?}");
        }
    }

    #[test]
    fn usage_flag() {
        let wrong = Some(Fatal::Message("usage: fx-microharness --usage [--json]".into()));
        assert_eq!(run_main(&sv(&["--usage", "--yaml"])).err(), wrong);
        assert_eq!(run_main(&sv(&["--usage", "--json", "--json"])).err(), wrong);
        assert!(HELP.contains("--usage [--json]") && HELP.contains("$(user-state)/usage-limits.json"));
    }
}

