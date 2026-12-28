# FX Micro-agent technical design

How fx-microharness is built, as an overview: the architecture, the module map, the crates, packaging and testing. Each topic's implementation is in its own design below, beside its behaviour; the behaviour overview is [functional-design.md](functional-design.md). The code is the code --- these documents point at it, they do not transcribe it; read the named module for exact behavior. The agent loop runs in a separate core process ([core-design.md](core-design.md)): the model client, the turn loop and compaction are fx-microloop's `microloop` (`api`, `turn`, `compaction`), and the session log `microprotocol`'s.

**Words:** the concept is an **agent**, a conversation and what runs it as one thing, **active** or **inactive** (the suite's glossary is fx-agents-arch's `docs/concept.md`, "Words"). This document is about the code, which keeps the older names (the `conversation` module, `.microspace/agents/`, the `/convo` commands, the protocol's session and its kinds), so it says "conversation" for an agent's memory and "session" for one run of the harness, the technical word, one active spell of an agent; the code follows the new words later.


## The designs by topic

Each topic's design holds its behaviour and its implementation together:

- **[Agent loop](agent-loop-design.md):** the turn as the human sees it, and the harness's side of it: the conversation record, how a turn ends and resumes, the provider and model binding, and what the harness tells the core
- **[Tools](tools-design.md):** the tools the model has, the folder agent's shells, starting other agents and the working directory
- **[MCP and Chrome](mcp-design.md):** mCP servers, loading tools on demand (tool search), and the Chrome tools
- **[File agents](file-agents-design.md):** file agents (editor and viewer agents): what they are offered and how a file session runs
- **[Configuration](config-design.md):** the config tiers, providers and models, a fresh install, a broken config and safe mode
- **[Sandbox](sandbox-design.md):** what the sandbox allows and denies, the rules' semantics, how the toolbox and the proxy enforce them, and the threat model
- **[Human control](human-control-design.md):** the human's control of a running agent: the gates (approval, prompt, question), interrupts, and the audit entries the gates write
- **[System prompt and rules](prompt-and-rules-design.md):** how the system prompt is assembled: the instruction files, rules and skills, rules on demand and unchanged re-reads


## Architecture

One process per major concern, a shared leaf, and two optional servers:

| Component     | Process                      | Role                                                                                                          |
| ------------- | ---------------------------- | ------------------------------------------------------------------------------------------------------------- |
| harness       | `microharness-core`          | the session: config, the conversation and its record, the gates, spawning the core, the toolbox and the proxy |
| cores         | fx-microloop, fx-microclaude | their own repositories: the agent loop (the API, or `claude -p`); the harness spawns one per session          |
| conversations | `microharness-convos`        | the one owner of the `agents/` format on disk (a library crate, no process; its README)                       |
| events seam   | `microharness-events`        | the events, the gates and the conversation record's writer: the bottom of the harness                         |
| config        | `microharness-config`        | the tiers and the frozen config, safe mode, the anonymous session, the sibling executables                    |
| terminal UI   | fx-microscope                | its own repository: draws the JSONL lines, asks the gates                                                     |
| shipped bins  | `microharness`               | the launcher routing and the terminal tests                                                                   |
| tool runner   | fx-microtoolbox              | its own repository: the sandbox authority, compiles the profile, spawns every tool inside it                  |
| network proxy | fx-microproxy                | its own repository: one per session, the network half of the rules                                            |

The harness never touches the filesystem on the model's behalf, and it performs **no policy checks of its own** --- enforcement is the kernel's job (below). Keeping the model loop, the policy interpretation and the effects in separate trust domains is the central decision of the whole design.


## Module map

```
microharness-core/    entry.rs, startup.rs --- fast exits (--init/--set-title/--export-env/--check),
               microspace guard, confined transfer-dir sweep (transfer.rs), missing-sibling + template warnings
               gitignore.rs --- the session-start repair of .microspace/.gitignore and
                 --check's unignored-.local finding
               instruction_files.rs --- the startup line naming the shared instruction and memory
                 files (user config's, macrospace's) that changed since this microspace last started
               (config, anonymous.rs, exe.rs and the assets live in the microharness-config crate, below)
               conversation.rs --- current conversation: lookup, pointer, flock
                 conversation/{providers,system_prompt,rules,replay,reread,recipient,
                 attachments,in_context,unlock}.rs; providers/model_tiers.rs (/tier, the pins);
                 rules/prompt_files.rs (the prompt files read, links confined)
                 (the agent's writer of the segments is in the microharness-events crate)
                 (names, meta.json, the lock and the store of conversations live in
                 the microharness-convos crate, below)
               workdir.rs ----- the conversation's working directory: kept, sent, shown
               audit.rs ------- the audit log's `tool-call` fields, who writes, the gate's warning,
                 the `sandbox` file denials and the `agent` `deleted` entry; audit/rules.rs the
                 `config` `rules` entry (the writing, the `approval` entries, the network
                 denials and the on/off state are microharness-events' audit.rs)
               rename.rs ------ a harness's `rename-agent` request: applied at the prompt, held mid-turn
               rename_convo.rs  the one-shot `--rename-agent TARGET NAME`
               copy_convo.rs -- the one-shot `--new-agent-from-copy PATH`: a copied package made an agent
               editor_context.rs the human's editor on their message: held, then written in
               file_mode.rs --- a file session (--file/--view): its files, about, the tools
                                 offered, the toolbox's file fields; file_mode/view.rs (the
                                 editor tools: view-input out, view-event in, the text kept)
               cores.rs ------- link.rs (spawn the core, drive its turns), toolhost.rs
                                 (the long-lived toolbox), cage.rs (microloop's seatbelt),
                                 idle.rs (idle compaction: the cache timers, when it is due),
                                 compacting.rs (the title's compacting step, every compaction),
                                 cold.rs (the cold-resume gate; cache.json; start-cache.json; cold/tests.rs),
                                 limited.rs (the limited state; limited.json), beacon.rs (the beacon mail),
                                 limits.rs (the usage limits kept, sent again after a replay;
                                 limits/store.rs the account's shared file, limits/report.rs --usage),
                                 spend.rs (the extra usage spend kept, sent again, the --usage line),
                                 output.rs (a running call's live output: throttle, tail),
                                 urgent.rs (urgent mail after a tool result)
               claude_account.rs --- the Claude accounts: --add-claude-account, the active one
               default_provider.rs, end_agent.rs, restart.rs, resume.rs, init.rs, place.rs,
                 progress.rs, pairing.rs, mail_check.rs, mail_prompt.rs, emergency.rs, check_data.rs,
                 logging.rs (the harness's log, and its children's level and agent; logging.md),
                 delete_convo.rs, list_convos.rs, scratch.rs, start_window.rs, mcp.rs,
                 start_phases.rs (how long each start phase took, in the session log)
               tools.rs ------- dispatch.rs (the model's tool list), netproxy.rs (the
                                 session proxy: spawn, handshake, its reports on the console),
                                 shells.rs (run-shell through the toolbox's shells), agents.rs,
                                 chrome.rs, links.rs, mcp_call.rs, pacing.rs, search.rs,
                                 tool wrappers: banners, gates, the executor spawn
               ui.rs ---------- jsonl.rs (the one front end: every event and gate a JSON
                                 line), jsonl_mode.rs (the JSONL session on stdio),
                                 slash_commands.rs, viewer.rs (the harness line)
microharness-events/   events.rs (Event, the Frontend seam), gates.rs (what an answer means),
               record.rs (the conversation record's writer), audit.rs, osc.rs,
               shell_escape.rs (the escapes' notices)
microharness-config/   config/{inference(live),conversation,toolbox,tools,tiers,tier_names,
               warnings,diagnose,safe_mode,unknown_keys,prompt_file,check_data}.rs,
               anonymous.rs, exe.rs, install.rs (production or last known good, from the executable's real path)
microharness-config/assets/   SYSTEM-PROMPT.md, builtins.json, defaults/microspace.toml, init templates
microharness-convos/   confined.rs, files.rs, lock.rs, meta.rs, names.rs, packages.rs,
               scratch.rs, store.rs (store/tmp.rs)
```

The toolbox, `microtoolbox` (runner.rs, the one-shot executor; session.rs, the sandbox authority; serve.rs, the long-lived toolbox; builtins/, the compiled-in file/web tools; the seatbelt profile template), lives in its own repository, fx-microtoolbox, checked out in `fx-agents/`; its [technical design](../../fx-microtoolbox/docs/technical-design.md) covers it. This document keeps the harness's side: how it spawns the toolbox and talks to it, and the policy the toolbox enforces.

The shared leaf all crates depend on, `microprotocol` (wire.rs, proxy_wire.rs, policy.rs, scripts.rs, locations.rs, spawn.rs, net.rs, cage.rs, pyfmt.rs, pyjson.rs, clock.rs), and the test support, `microprotocol-testkit` (serial() and the test-substitution seams), live in their own repository, fx-microprotocol, checked out in `fx-agents/`; this workspace depends on them by git tag (`git = "file:///.../fx-microprotocol", tag = "v2.1.0"` in the root `Cargo.toml`'s `[workspace.dependencies]`, recorded in the committed `Cargo.lock`), so a change to fx-microprotocol reaches this repo only when the pin moves; see its [README](../../fx-microprotocol/README.md) and [technical design](../../fx-microprotocol/docs/technical-design.md).

The terminal UI is fx-microscope (MICS), a separate repository holding only
`microprotocol` in common with this workspace: lib.rs (event_line draws a line,
gate_line answers one), console.rs, input.rs (rustyline), align.rs, osc.rs,
gates.rs (the terminal reads), shell.rs (the human's own $/$$), settings.rs
(crossing on the wire), host.rs (the launcher and its pump).

Dependencies point one way: `microharness-core` depends on `microprotocol` alone (the core links no terminal code in any configuration); so do the toolbox and the session proxy, in their own repositories (fx-microtoolbox, fx-microproxy), so the terminal UI reaches the core through the JSONL lines alone (docs/protocol.md) --- the shared leaf that carries the wire formats, the policy types and the rule compilation, so the processes never import one another. fx-microscope, in its own repository, likewise depends on `microprotocol` alone. `microharness` links `microharness-core` and is the only crate that ships both sides of the launch: its bins hand every drawing session to the launcher, which spawns the UI process (from the fx-microscope repository, resolved beside the executable) and pumps the wire between it and the core child. Session-level state (the live conversation, the provider binding) sits behind set-once pins in module state (`providers::set_provider`, `sessionlog::set_log_file`), so tests substitute through the same seams callers use. Where a lower unit needs state the harness owns, the owner registers it at startup (the attachment-dir hook into the model client) or per REPL (the slash tools' late-bound executor, bound to the live loop). The harness and the sandbox authority are separate executables --- `fx-microharness` and `fx-microtoolbox` --- and the session proxy, the network enforcement surface, is a third: `fx-microproxy`, a sibling of the toolbox that the harness spawns at session start (see [architecture.svg](architecture.svg) and [core-design.md](core-design.md#the-session-proxy)). The harness and the toolbox ship in this repository's release version; the proxy, the cores and `microprotocol` each version in their own repository, and the handshakes' protocols are what must agree.


## Splitting the core into crates (steps 1 and 2 done, step 3 held)

`microharness-core` is the hub of the harness and by far its largest crate; one edit rebuilds and retests all of it (the tools' tests are most of the time). Its modules call one another in every direction (conversation reaches up into cores, tools and ui; tools reach into cores, file_mode, ui and workdir), so the split follows the model of the macro harness's: leaf crates cut from the bottom, the core left as the hub; no path is re-exported, every caller imports from the crate that owns the item, and nothing outside this workspace changes.

- **Rules of the split:** no behaviour change; each step builds, passes clippy and runs the tests of what it moved before it is committed; a crate depends only on the crates below it; a call upwards (a back edge) becomes a hook, a function-pointer slot in the lower crate that the hub fills in at start (`microharness_core::install_hooks`), and an item that both sides need moves down to the lowest crate that can own it
- **Test support:** the `#[cfg(test)]` helpers other crates' tests lean on (the events recorder, the OSC sink) sit behind a `test-support` feature of their crate, which the core's dev-dependencies turn on


### Step 1: `microharness-events` (done)

- **Moves:** `ui::{events, gates, osc, shell_escape}`, `ui::slash_commands::COMMANDS` (the list of names alone) and `conversation::record` (the writer of the segments, a leaf already: it reads the segments crate and its own statics only)
- **Why together:** the events' `emit` records a notice and the gates record an approval, so the recorder sits beneath them; `emit` and `outln!` are used by nearly every module, so this is the bottom of the graph
- **Back edge cut:** the unpinned front end (`ui::jsonl::UNPINNED`, which drops events and reads EOF at every gate) becomes `events::UNPINNED`, a null front end in the crate that behaves the same
- **Also cut:** `record::retract` returns the entry it filed, and the core's own `conversation::replay::retract` shows it live (`replay::live` reads the config); the tests of `gates` and `record` lean on the config, the tools and the slash commands' fixtures, so they stay in the core (`ui/gates_tests.rs`, `conversation/record_tests.rs`)
- **Stays in the core:** `jsonl` (it reads `editor_context`, `cores::idle` and `workdir`), `jsonl_mode`, `slash_commands`, `viewer`
- **No re-exports:** callers import `microharness_events::{events, gates, osc, shell_escape, record}`; the `outln!`/`outline!` macros' `$crate` paths point into the new crate


### Step 2: `microharness-config` (done)

- **Moves:** `config` (with `config::*`), `anonymous`, `exe`, the `assets/` directory, and `VERSION` and `truthy`; the init templates are `assets::*` constants, which `init` reads
- **Depends on:** `microharness-events` (`set_provider` emits `ProviderChanged`; `tui_settings` lists `COMMANDS`)
- **Back edge cut:** `reload` ends the session state's reset (`reset_session_state`, which reaches the conversation, the cores and the viewers) through `config::ON_RELOAD`, a hook the core's `load_config` and `reload_config` install before they call the crate's; the core's `test_config::{micro, micro_unloaded}` install it for the tests
- **Tests:** the config tests that start a whole session (those reaching `startup` or `conversation::rules`) are in the core's `config_hub_tests.rs`, built on the crate's fixtures (its `test-support` feature: the testkit microspace and the `config::tests` helpers)
- **No re-exports:** callers import `microharness_config::{config, anonymous, assets, exe, VERSION, truthy}`


### Step 3: `microharness-tools` (held, for arch to decide)

- **Moves:** `tools` (`dispatch`, `netproxy`, `shells`), `cores::toolhost` and what it needs of `cores::output`
- **Depends on:** `microharness-events`, `microharness-config`
- **Back edges, as hooks:** the conversation's `env_vars`, `slash_commands::{is_safe, run_for_tool}`, the file mode's extension points (`active`, `took_reply`, `toolbox_args`, `tools`, `view::run`, `view::write_through`), the folder session's working directory (`workdir::{current, take_reply, take_shell}`), the viewers' `OPENED` flags and `harness_offers`, and the live `Session`
- **Why it is held:** the back edges are not a few seams but a web. `file_mode` calls the tools (`view` returns `ToolResult` and `Interrupted`) and the tools call `file_mode` in five places, so the file mode and `tools::{ToolResult, Interrupted}` would have to move down together, and `file_mode` in turn reads the conversation's meta and the viewers. `workdir` reads the conversation's `Meta`; `dispatch` takes the live `Session` of `cores`, which holds the status the whole UI reads. Doing this means about ten hooks (one `Hooks` struct with no-op defaults, installed by the core) plus moving `Session`, `ToolResult` and the `OPENED` flags down, and splitting the tools' tests between the crate and the hub (`shells`, the slash tools' and `toolhost`'s tests reach the hub). That is a design decision about where `file_mode`, `workdir` and `Session` belong, so it waits for arch
- **Gain so far:** the config crate's tests run alone in under a second, and the events crate's likewise; the tools' tests (most of the core's time) are what step 3 would free
- **Why last:** it is the one that pays most (the tools' tests are the bulk of the core's test time), and it needs the most cuts; steps 1 and 2 remove the edges it shares with them first


## Assets

The mutable parts live with their owners, kept out of code: the base system prompt and init templates in `microharness-config/assets/` (`SYSTEM-PROMPT.md`, `builtins.json` --- since the port only the primitive schemas are there; script tools are synthesized from curation, never hand-written), and the seatbelt profile template in fx-microtoolbox's `crates/microtoolbox/assets/` (`sandbox.sb`, `{{RULES}}` and its other placeholders filled by the compiler; it lives with the toolbox, the only process that compiles profiles). Editing the model's instructions or primitive tool set is a markdown/JSON edit, not a code change.


## Packaging and versioning

A Cargo workspace of crates (`microharness-core` the harness, `microharness` the shipped bins + terminal tests), shipping `fx-microharness` (+ the aliases `mica`, `fx-microagent` and `microagent`, each the same entry with every flag). The toolbox, `fx-microtoolbox`, is its own repository, on its own versions: the harness checks only that it is installed beside it, and its handshakes' protocols (the control link's `ready`, the runner wire's `protocol`) are the compatibility check. The shared leaf `microprotocol` and the test support `microprotocol-testkit` are fx-microprotocol's, a path dependency on `../fx-microprotocol/crates/`; the session proxy, `fx-microproxy`, is its own repository, like the cores, depending on `microprotocol` by path too. The harness reports its own release (`CARGO_PKG_VERSION`, in `--version`, `/version`, the hello and the session record), never `microprotocol::VERSION`, which is fx-microprotocol's. The terminal UI, fx-microscope (MICS), is its own repository depending on `microprotocol` as a git dependency. The version is a literal in `[workspace.package]` --- the release flow bumps it, regenerates the version goldens (the `scenarios` golden and the recorded session in `docs/protocol-session.jsonl`), tags, publishes the release binaries as assets on the tag's GitHub release (a tarball and its `SHA256SUMS`), and installs that published release with `install-release` (`fx-agents-install`), so what is installed is exactly what was published; `install-binaries` (`cargo install` from the checkout) is for development builds only. Dependencies are few and pinned: `ureq` (native-tls), `serde_json`, `toml`, `tempfile`, `regex`, `base64`, `libc`, `uuid`.


## Testing

cargo-nextest, fast enough to run constantly (<1s sandboxed modules aside). Tests exercise the modules through set-once pins and the spawn test seam (fake streams, fake spawns) plus end-to-end runs of the real binaries (`CARGO_BIN_EXE_*`, the terminal tests in `microharness/tests` with their goldens, regenerated deliberately with `UPDATE_GOLDEN=1`). The tests are two suites, inside the sandbox and outside it (nextest profiles `inside` and `outside`, the outside list in `.config/nextest.toml`); [testing.md](testing.md) has the split and each outside test's reason. The `release-gate` script runs them: its `quick` mode (a daytime release) runs plain nextest on the packages changed since the last `v*` tag and their dependents, optionally narrowed by a filter; its `full` mode (the end-of-day regression run only) runs the whole suite under coverage with the 95% line floor, both profiles through `release-gate` with `unsandboxed: true`.


## Future work (parked)


### Phase two

- unconditional plumbing allows for the runner's own interpreter/stdlib (currently satisfied by the shipped config's read rules)
- eager conflict detection: `allow files-write` + `deny files-read` over the same region is incoherent (writes read for sha verification) and should be a startup error
- **minimal mach-lookup allowlist**: the profile denies XPC lookups wholesale and claws back named services; some XPC services are powerful confused-deputies. replace with an explicit allowlist discovered by running a battery (the toolbox, git, cargo, curl) under a logging profile and unioning the denials. cost: new commands needing a new service fail with cryptic errors --- consider shipping the list in the config's rules rather than hardcoded plumbing. **largely delivered (2026-09)**: the profile imports Apple's `system.sb`, whose named allowlist does the base work; the claw-back is binary (deny all XPC lookups). **the TLS campaign (2026-10, v1.37.6--7) sharpened the practice**: the missing services were found not by guessing names but by streaming the kernel's mach-lookup denial log while the failing workload ran under the real profile --- `trustd.agent` and `com.apple.SecurityServer` (Security.framework's trust evaluation, which native-tls triggers and Go binaries share); the denial log is the discovery tool. agreed (2025-09): noted.

(delivered from the old phase-two list: the local proxy for per-host network rules --- see Network semantics.)


### VM-based sandboxing

Parked investigation --- seatbelt remains the enforcement model. Its hard walls, as they stand:

- **Rust binaries start now** --- resolved (2026-09, v0.22.10): the wall was never policy but missing mapping primitives; the `system.sb` base provides `file-map-executable` and dyld's mapping syscalls, and uv/ruff/ripgrep run sandboxed (see Plumbing, not policy). What remains seatbelt-hostile:
- **JIT runtimes are SIGKILLed outright** (Bun-built CLIs) --- no W^X story.
- **network was verb-wide** until the local proxy restored host scoping (above); path-level rules would still need the VM (or a MITM proxy)

A **macOS virtual machine** is the candidate second enforcement model: the VM boundary replaces seatbelt, so arbitrary host toolchains work unmodified (JIT runtimes), network policy moves into the guest where per-host rules are ordinary, and the full-power class of operations that today is gated only by the approval of `run-shell` with `unsandboxed: true` would gain a real cage. (The toolchain argument mostly evaporated when native binaries became runnable --- see above; the JIT and path-level-network arguments remain.)

The architecture maps cleanly: the toolbox's JSON protocol is transport-agnostic (stdin/stdout today; vsock or ssh into the guest tomorrow), `run-shell` becomes a guest shell, and the approval gates are unchanged.

Candidates to evaluate (this space moves fast --- verify afresh when picked up): Apple's Virtualization.Framework (native macOS guests on Apple Silicon), and Tart (VMs over it). Apple's container runtime work targets Linux guests --- likely the wrong shape for macOS-native toolchains.

Open questions to resolve before committing:

- boot/resume latency versus the interactive agent loop and the 60s tool timeout (snapshot? pre-warmed VM pool?)
- microspace sharing: virtiofs mount --- does the file tools' expected_sha discipline see one consistent filesystem across the boundary?
- host memory budget on the MacBook Air; image build/update lifecycle versus seatbelt's zero setup
- decision rule: if sandbox overhead becomes perceptible per tool call, stay on seatbelt


### The run-shell authority model

Settled: one tool with a flag. Each tool takes `unsandboxed`, and the old `-unsandboxed` names are refused, with a hint naming the call that replaces them (docs/tools-design.md, "One value"). The question as it was argued:

For merging into one tool with a flag: mechanically it *is* one decision --- the approval gate is what protects, not the tool count, and the schema drops an entry.

For keeping two tools (the design until the flag): a flag is a parameter, a name is an authority --- the sudo pattern. The model declaring run-shell-unsandboxed is a deliberate semantic act; flags get set reflexively, and `sandboxed: false` is the path of least resistance the model may drift into. The distinct tool call is also more salient for the human scanning the transcript. Note the pattern extended across the tool set: every tool now ships as a sandboxed name plus a `-unsandboxed` twin --- run-shell is no longer the only dual-authority tool.

A third option, if consolidation is ever wanted: merge the *retry loop* instead of the tools --- on EPERM, run-shell inlines the human gate then and reruns on approval (one tool call, one prompt). Tradeoff: the human loses the model's filtering between "command is buggy" and "policy said no", so every EPERM becomes a prompt.
