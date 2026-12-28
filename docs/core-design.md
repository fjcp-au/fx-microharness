# Core design: microloop and microclaude

## Idea

microharness doesn't run the LLM loop itself. It spawns a **core** that does it, and talks to
that core over the **core protocol**. There are two cores:

- **microloop** (`fx-microloop`, crate `microloop`, repo fx-microloop): the DIY loop,
  calling an LLM API provider directly.
- **microclaude** (`fx-microclaude`, crate `microclaude`, repo fx-microclaude): drives the
  Claude Code CLI (`claude -p`) on the user's subscription, for personal use.

"Core" is the family name. A conversation runs on one core at a time, the one its provider names (a `protocol = "claude-code"` table runs the claude core): `/provider claude-code-opus` moves it onto the claude core, an API provider moves it back. The next prompt stops the running core and starts the other with a fresh `load` of the record, after a `session` entry naming the new core, so each core can tell its own turns from the other's.

## Responsibilities

| Process                 | Owns                                                                                                                          |
| ----------------------- | ----------------------------------------------------------------------------------------------------------------------------- |
| Microscope / macroscope | UI. Unchanged.                                                                                                                |
| microharness            | REPL, gates, conversations (`agents/…`) and their record (the segments), spawning the core, the toolbox and the session proxy |
| Core                    | The agent loop and its context, built from the record microharness sends it                                                   |
| fx-microtoolbox         | Tool definitions and execution (MCP server). The sandbox authority: runs each tool process inside seatbelt                    |
| fx-microproxy           | The session proxy: the host/port allowlist for every child's network traffic, and its reports                                 |
| Tool processes          | Shell, file tools. Always inside seatbelt                                                                                     |

## Channels

Every channel between the processes, and the protocol on it, is listed in fx-microprotocol's [core-protocol.md](../../fx-microprotocol/docs/core-protocol.md#the-channels): the front end's JSONL ([protocol](protocol.md) v2), the core protocol, the toolbox's control link and MCP socket, the proxy wire, and the cores' own (Claude Code's stream-json, the fx-nanomcp relay).

Seatbelt sandboxes: tool processes (both cores), microloop itself, and `claude -p` with
fx-nanomcp (microclaude). Both cages have one shape, `microprotocol::cage`: network only
to the session proxy and the toolbox's socket, home unreadable but for named paths, writes
denied but for named paths. microharness, microclaude, the toolbox and the proxy run
unsandboxed.

The toolbox is long-lived: microharness spawns it once per session, not once per tool call.
Control has to be on stdio, so MCP goes on a Unix socket. A socket handles connect and
disconnect cleanly, which FIFOs don't.

The session proxy is a process of its own: see [the session proxy](#the-session-proxy).

The **control** link carries what only microharness can decide or show. The toolbox forwards
each MCP call to microharness, which runs it through its existing tool layer: banners, gates,
ask-human, slash commands and credential injection. That layer's one executor step comes
back to the toolbox as an `exec` request, so the toolbox still spawns every tool process.
The toolbox is the single source of truth for tool-call events. Each call carries the
core's call ID (`_meta["mica/callId"]` from microloop, `_meta["claudecode/toolUseId"]` from
Claude), which matches the core's `tool_use` event. microharness serves the calls in the order
the core announced them: a call waits for its `tool_use` (up to half a second), so the gates
come up in the order the model asked.

**The toolbox's protocol is enforced at `ready`** (`toolhost::protocol_refusal`): a toolbox
whose `ready` names a control protocol below `toolhost::TOOLBOX_PROTOCOL` (8: every tool
honours `cwd`, the tool list goes unasked, a request carries `injected` credentials, an exec
streams, a file session's `--file` works) is
stopped, and the session shows `fx-microtoolbox speaks control protocol 5, and this harness
needs 8 or later --- reinstall ...`, as for a core.

**The shell link and the identity line** (control protocol 11, `tp::shell_link::TOOLBOX_SHELLS_PROTOCOL`; fx-microprotocol's `docs/agent-shells.md`):

- **The link:** fx-macroharness gives MICA its end of a socket pair, named in `MICA_SHELLS_FD` (`shell_link`).
  - `shell_link::take_env` reads and clears the variable at the start, and makes the fd close-on-exec, so no child but the toolbox inherits it.
  - It goes to the toolbox only when `fx-microtoolbox --features` names `agent-shells`: an older toolbox would leave it open in its runners. Otherwise MICA closes it.
  - `toolhost::start` names it in the toolbox's environment and keeps it open across that one exec; `restart::reexec` carries it to the new MICA.
- **The `hello`** names `agent-shells` only when the toolbox takes the link; the harness answers with `agent-shells` in its `harness` line.
- **The identity line:** `toolhost::sync_identity` sends `shells_identity` (the agent's name, home, tmp folder and package, and whether the harness offers `agent-shells`) to a toolbox at level 11 or above.
  - It goes at the toolbox's start, after a rename or a package move (`conversation::point_at`), and after each `harness` line; an unchanged one isn't sent again.
  - The toolbox puts the latest values into every later tool call and shell command.
- **A rename keeps the toolbox** under `agent-shells` (`toolhost::follow_rename`): the same stamp, a level-11 toolbox and the feature offered. The toolbox holds the shells, so a restart would end them. Any other change of agent starts a new toolbox, as before.
- **The shell tools go to it** under `agent-shells` (`toolhost::holds_shells`): [tools-design.md](tools-design.md), the folder agent's shells.
- **The stop waits longer:** `toolhost::stop` gives a toolbox that holds the shells `cores::STOP_GRACE` (5 s), not 2 s.
- **A crash is said once:** the reader sees the toolbox end while it is still the host (a stop takes the host first), and the next turn's context carries `[shells lost: the toolbox stopped unexpectedly]`.
- **The shells lines up:** the reader takes `shells_resumed` (the shells it reran at its start) to the next turn's `[shells resumed: ...]` line, and hands a `busy_shells` answer to the question that asked it (`toolhost::busy_shells`, for the agent's own restart and end-agent). A shells line it can't read goes to the session log (`toolbox-unreadable`).

`list_tools` is answered by microharness's toolbox reader thread as it arrives, not by the
session loop. A core lists its tools as it starts, often while the session sits idle at the
prompt, and an unanswered list would time out into a session with no tools. `call` and
`cancel` go to the session loop and are served during a turn.

`log` (fx-microtoolbox v1.70.1 on: `{"type": "log", "message": "fx-microtoolbox: refused MCP connection N: <why>"}`) is also handled on the reader thread: each one becomes a `toolbox-log` line in the session log, the toolbox's words as `text` (a debug line), so a refused connection is logged even while the session idles. A line the reader can't read is a `toolbox-unreadable` warning, with the line's type and size, never its text. Any other unknown type is ignored.

**Concurrent read-only calls:** Claude Code runs an MCP tool alongside others only when its
definition carries `annotations.readOnlyHint: true`. `toolhost::READ_ONLY_TOOLS` is the one
list of the tools that change nothing and never prompt (the sandboxed readers and fetchers);
every other tool, the unsandboxed-only `render-web-page` and every curated script stays serial, and a test
pins the list. `run-shell` (the sandboxed form) carries the hint too, but only when the toolbox holds the agent's shells (`toolhost::OVERLAPPING_TOOLS`, `overlaps`): then its calls overlap through those shells, up to `shell::MAX_SANDBOXED` at once. A call with `unsandboxed` true runs alone all the same (`OneCall::kind` makes it a barrier, as it asks the human), and `shell-wait` and `shell-interrupt` stay serial. The field exists only in the MCP shape: the harness's own wire is unchanged.

The hint only lets Claude Code issue the calls together; the session loop (`link.rs`) then
serves them together, so a slow fetch no longer holds up a quick read:
- **Order and the barrier:** the queued calls are looked at in the order the core made them
  (`next_step`, over the `FLIGHT` count of reads and named shells in flight). A read-only call
  goes to a worker thread; so does a `run-shell` under a harness with shells, unless it names a
  shell that a call in flight uses (it waits for that one: calls naming the same shell run in
  order), or `MAX_SANDBOXED` shell calls are in flight. Any other call waits until nothing is
  in flight, then runs alone on the session loop as before. The queue is in order, so a read
  behind a waiting write waits too: a write never overlaps a read or a shell call.
- **Results:** a worker sends its `result` the moment it is ready, matched to its call by the
  toolbox's control id, so results can come back out of order.
- **Limit:** at most `MAX_WORKERS` (4) reads run at once; the rest wait their turn.
- **No session:** a call on a worker runs through `dispatch::run_beside`, which takes no
  `&mut Session`; the shared state it touches sits behind short locks. Two shell calls may
  end together, so the working directory is moved one at a time (`workdir::take` and
  `Meta::update` each hold a process-wide lock).
  Several `run-shell` calls can wait for the harness at once: `shells::WAITING` lists each
  waiting call with its own channel, and `heard` hands an answer to the call it names, in
  whatever order the answers come. `in_context::attach`
  checks and marks the rules on demand as one step, so two concurrent reads under one scoped
  rule deliver its text once; `reread::stub` (the unchanged-since-last-read check) is one
  locked step too.
- **Per-call context:** the call a tool's banner belongs to (`events::with_call`) and the
  call's control id (`toolhost::set_current_call`) are per thread; the proxy's network reports,
  which arrive on another thread, go to the latest call still running.
- **Interrupt and cancel:** the toolbox's `cancel` for any call in flight, or ^C, raises the
  abort flag; each waiting request that takes it passes it on while others still wait, so all
  of them stop. A call starting at that moment may clear a pending abort (a known edge). A
  waiting shell call looks at the flag with the others: `shells::ask` takes it only when no
  other call waits, and a call stopping its command (waiting for `shell-interrupt`'s
  answers) ignores a flag that others still need to see. The loop's own pump takes the flag
  only when no shell call is in flight. One ^C so stops every shell call in flight, each by
  its own `shell-interrupt`. A toolbox `cancel` for one call raises the same one flag, so it
  stops every shell call in flight, not only that call. A ^C that races a worker still
  shaping its answer may leave the flag set: the loop then takes it and interrupts the turn
  (acceptable).
- **Cores:** every call that arrives through the toolbox gets this, which in practice is the
  Claude Code core's. The micro core's own tool-call path is not changed by this; milo
  (1.107.0 on) sends a block's `run-shell` calls together (`call_many`), and they overlap
  here as far as they reach the scheduler together (to be confirmed with a live block).
- **Plan modes:** the `run-shell` hint must come off (`OVERLAPPING_TOOLS`) if a plan mode is
  ever passed through to Claude Code, because the hint lets the CLI run it without asking.

At the start of every turn, before the request goes to the core, microharness also sends the
toolbox the tool list unasked: `{"type": "tools", "tools": [...]}` with no `id`, built by
the same code as the `list_tools` answer (`toolhost::push_tools`). The toolbox compares it
byte for byte with the last list, and only a real change sends its MCP clients
`notifications/tools/list_changed` (an MCP server's tools coming or going, say). The
scripts' part of the list is read once per agent, when it starts (`dispatch::script_definitions`):
a script added, edited or removed mid-run reaches the agent as its own tool only at its next
start or restart, so a mistimed install never rewrites a live agent's cache; the `run-*-script`
runners reach it by name at once. The list must be byte-for-byte stable for the same scripts
(sorted script directories, insertion-ordered JSON, no per-call fields): a spurious change
would rewrite Claude's whole cache every turn.

An `exec` may carry `"stream": true` and
`"call": N` (the control id of the `call` it serves); the toolbox then sends the exec's live
output as `exec_output` frames before its `exec_result`, which microharness relays to the
front ends as `tool-output` (`cores::output`, technical-design.md). microharness asks only a
toolbox whose `ready` says 7 or later; an older one runs as before.

A built-in's asks (control protocol 12, fx-microprotocol's `tool_ask`; tools-design.md has what each kind does):

- **The `ask` arm:** the reader thread hands an `ask` to the exec serving its `call_id` (`toolhost::route_ask`, through the `ASKS` slots).
  - No slot for that id (the call ended, or never was), or an unreadable line: an `answer` with `ok` false goes back at once.
- **The slot:** `exec_waiting` opens an `AskSlot` for its exec's `call` and drops it when the exec ends; an exec with no `call` opens none.
  - It answers each ask on the call's own thread, between its 20 ms waits, through `tools::tool_asks::answer`.
  - The time an ask takes is added to the exec's deadline: `ask-human` can wait for hours.
  - An ask after the call was cancelled is refused.
- **The commands table:** `toolhost::sync_commands` sends `commands` (`slash_tools::commands`) to a toolbox at level 12 or above.
  - It goes at the toolbox's start and with each tool list pushed; an unchanged one isn't sent again.
- **The moved tools:** while `toolhost::holds_tools` (level 12 and up), a call to the agents' tools, `set-pacing`, a macro line's tool, a human tool or a slash command's tool goes to the toolbox as an exec (`tools::moved`).
  - The built-in asks for the tool's line, a human answer or a command; a toolbox at 11 or below gets none of these calls.
  - A command runs on the session: the call lends it to its exec (`toolhost::exec_lending`), and the ask is answered on the call's own thread.

```text
toolbox → microharness   ready · list_tools · call · cancel · exec_output · exec_result · log · ask
microharness → toolbox   tools · result · exec · exec_cancel · answer · commands
```

## The session proxy

`fx-microproxy` (crate `microproxy`, in its own repo, fx-microproxy, checked out in `fx-agents/`) is the only network way out of the sandbox. Its own docs ([README](../../fx-microproxy/README.md), [technical design](../../fx-microproxy/docs/technical-design.md)) cover the proxy itself: its listeners, the matcher, the relay. Its wire with the harness, `microprotocol::proxy_wire` (no arguments; the chain's network rules as the one `rules` line on its stdin; `ready` and `report` lines on its stdout; EOF on stdin is the shutdown), is specified in fx-microprotocol's [core-protocol.md](../../fx-microprotocol/docs/core-protocol.md#the-proxy-wire). This is the harness's side. microharness spawns it once per session, at session start, as a sibling of the toolbox (not its child), in its own process group, and writes the rules line first.

- **Its listeners are its own decision.** It binds the enforcing listener (`port`) only when the chain could allow network traffic; an all-deny chain gets none. It always binds the open listener (`open_port`) for unsandboxed children: allowed whatever the rules say, reported and marked `"unsandboxed": true` --- visibility, not enforcement ([technical-design.md](sandbox-design.md#network-semantics)). The two never reach each other. It also binds a core listener (`core_port`) when the rules line carries `core_rules`: the cores' own allowlist, apart from the tools' (below).
- **A proxy that could not bind** reports `"event": "fatal"` right after `ready`; microharness shows it as the "network proxy could not start" warning at session start.
- **The cores have a listener of their own.** The rules line is built with `proxy_wire::rules_line_full` (`netproxy::rules_line`), with `report_unlisted` from `[toolbox] web-reads` ([sandbox-design.md](sandbox-design.md#network-semantics)): the chain's network rules for the tools, and `core_rules` for the cores. The `core_rules` are the `[harness] rules` tiers (`config_tiers::harness_tiers`, `op = "network"` only, a port required) followed by `policy::provider_host_rule(api-url)` for each configured provider and for the claude core's `api.anthropic.com:443`, deduplicated. Tools never reach the provider hosts through this: they go through `port`.
- **Ports flow one way.** microharness passes `core_port` to the claude core's `--proxy-port`, to microloop's cage and `HTTPS_PROXY` (`netproxy::cores_port`: when the `ready` line has no `core_port`, as from an older proxy, it falls back to `port`, today's single listener), and `port` and `open_port` to every toolbox spawn (`--proxy-port`, `--open-proxy-port`; the long-lived one and one-shot runs alike), which points its sandboxed and unsandboxed children at them. Neither core starts without a proxy.
- **Reports flow up its own stdout.** microharness's reader thread shows each one on the console (`net: DENIED …`, `net: allowed (unsandboxed) …`; quiet hosts stay off it), as a `notice` and an `activity` event, through `events::emit_repeatable`: a line the same as the one just shown, nothing shown in between, is counted instead, and the run ends with one `… × N` line, emitted before whatever ends it (`events::emit` and `emit_run` flush first; so does `netproxy::stop`). Every report shown also goes to the session log, as `net-report` with the report nested under `report` and its `call`. The toolbox's control link carries no network traffic at all.
- **Each report is matched to its call by time.** The proxy cannot tell its clients apart, so the harness does: `events::report_call` gives the call `serve_call` is serving (`events::with_call`), else the one that ended under `REPORT_GRACE` (500 ms) ago, since the proxy's pipe and the toolbox's are read on different threads and a call's last reports can trail its result. Calls run one at a time, and the next starts only once the model has read the last one's result, so the grace cannot catch the next call's. `netproxy::net_fields` turns the report into the `net` field (`call`, `verdict`, `host`, `port`, `unsandboxed`, `rule`, `reason`), carried by both lines as `Event::WithNet` and by the recorded notice (`record::notice_with`). The repeat run is keyed on the call too, and its count line adds `count`. The field is fx-microprotocol's `NetReport`: `to_wire_line` sets it on the wire `notice` and `activity-event`, `notice_with` on `Body::Notice`.
- **It dies with the session.** microharness closes the proxy's stdin as the session shuts down (killing it only if it lingers); a dead harness closes the pipe the same way. A proxy that exits on its own takes both ports with it (fail closed): microharness says so, and later spawns get no ports.

## The core link

The core protocol (`microprotocol::core_wire`: the spawn, `load`, `configure`, the turn messages, `entry`, `retract`, `compacted`, `CORE_PROTOCOL`) is specified in fx-microprotocol's [core-protocol.md](../../fx-microprotocol/docs/core-protocol.md#the-core-protocol), and the conversation record it carries in its [segment-format.md](../../fx-microprotocol/docs/segment-format.md). This is the harness's side.

- microharness spawns the core with `--conversation DIR --socket PATH` (no `--session-log`: each core logs to its own folder, [logging.md](logging.md)), the toolbox token in `MICA_TOOLBOX_TOKEN`, then sends `load` and `configure`, and waits for `ready`.
- **The protocol is enforced at `ready`** (`link::protocol_refusal`): a core whose `ready` names a different `CORE_PROTOCOL`, or does not read as a `ready` (no `protocol`), is refused before its first turn. The session shows `[core: fx-microloop speaks core protocol 2, and this harness speaks 3 --- reinstall ...]`, naming the binary to reinstall. Since the cores build and install from their own repos, a mixed install fails loudly here rather than misbehaving quietly on a wire it may not speak.
- **A `ready` with no `instructions` claim** gets a second `configure`, with the whole prompt ([instructions-pieces.md](instructions-pieces.md#rollout)).
- microharness writes the conversation record: a core reports what the model did, and gets the record back at start. The cores keep `--conversation DIR` (for `attachments/` and `claude-session`) but read and write no conversation file. Approvals, shell runs, notices and `user` entries are microharness's own; it assigns every entry's `seq`.
- Cores read no config: `configure` carries the provider (with its key), the system prompt and the compaction budget (the active provider's own `compact-at-tokens` if its table sets one, else the global threshold), and microharness fills in every default (the Anthropic `thinking` default: adaptive, summarized), so the core never guesses. A `/provider` switch is a later `configure`.
- `ui` events are the front end's wire events: microharness forwards them as they are.
- **yield** is how a slash tool that switches conversations waits for the running turn to end once its tool results are in. Microharness sends it before that call's result, so the core has seen it by the time it holds the results.
- Ctrl-C during a tool call aborts that call ("aborted by user (CTRL-C)") and the model
  carries on. Ctrl-C while waiting for the model sends `interrupt`.
- The core and the toolbox run in process groups of their own (`exe::own_process_group`),
  so the terminal's Ctrl-C reaches only microharness: the children hear of it as
  `interrupt` or a cancel, never as SIGINT. So does the session proxy.
- **No orphans** (a supervisor that SIGKILLs the harness, e.g. maha): the toolbox and the
  proxy get a pipe for stderr, not the harness's own, which a supervisor reads and which
  an inherited copy would hold open; `exe::relay_stderr` copies their lines to the
  harness's stderr from a thread that ends at their EOF, and reads bytes, so a line that
  is not UTF-8 never stops it (a stopped reader would close the pipe on a child that
  lives, and its next write would fail). The core's stderr was always a pipe, read the
  same way into the session log. The end of a session
  (`cores::stop`) closes the core's, the toolbox's and the proxy's stdin together, waits
  for all three on one shared deadline (`cores::STOP_GRACE`, the core's old five seconds; a healthy stop returns as soon as all
  three are gone), then kills what
  is left by process group (`exe::kill_group`), so a runner or grandchild goes with its
  parent. A child that exits in time is reaped as it is, its group not signalled: the
  toolbox SIGTERMs its runners at stdin EOF, and each runner's abort path kills its tool's
  group, so a SIGKILL of the group after a clean exit would pre-empt that. A single stop (a
  deleted conversation's core and toolbox) keeps its own wait.
- Attachments: microharness files them in the conversation's `attachments/` dir and returns
  their names in the MCP result's `_meta["mica/attachments"]` (microloop stores the names
  and lifts the bytes at request time), with the images inline for Claude.

## microloop

microloop is an MCP client. It gets its tool list from the toolbox over the socket, runs the
loop against the LLM API provider over HTTP (Messages or OpenAI SSE), and calls tools over
MCP. microharness spawns it inside a seatbelt (`cores/cage.rs`), as microclaude spawns Claude
Code; what the cage allows comes from microloop's technical design, "Seatbelt needs":

- **Network.** Only the session proxy and the toolbox's socket. microharness sets `HTTPS_PROXY`/`HTTP_PROXY` (both cases) to `http://127.0.0.1:PORT` and clears `NO_PROXY` and `ALL_PROXY` (both cases), so every request goes through the proxy. With no proxy running, microharness refuses to start the core, naming the rule it needs.
- **Provider hosts.** No `[toolbox]` rule is needed: each provider's `api-url` host and port is a core rule the harness derives (`source = "provider"`; `private = true` for a local host, so a model server on loopback or the LAN is reachable, which a wildcard never is). Extras, such as a redirect target, go in `[harness] rules`; a `[harness]` deny shadows a derived allow. The harness judges no rule: the proxy refuses a host no core rule allows with a 403 naming `[harness] rules`, and microloop reports it as an api error. A `[toolbox]` allow naming a non-local provider host is not needed and opens that host to the tools: the harness warns once per host, per session, and edits no config. Its `allowed` reports stay off the console (the host and port), like Claude's API host.
- **Files.** Reads: home itself, the core's own executable, the state dir, the conversation's `attachments/` and the socket's dir, plus `file-read-metadata` on those paths' ancestors under home (for `realpath`). Writes: the state dir, the core's own log folder (`logs/fx-microloop/` in the state dir, made before the core starts; [logging.md](logging.md)) and `/dev`. No cwd, no temp dir, no config or credentials: they all come in `configure`.
- **Processes.** No exec but the core's own executable (which `sandbox-exec` execs under the profile), and no fork: microloop spawns nothing.
- **Tests.** The core-link tests' scripted fake core is a Python script, which the cage would refuse; a debug build spawns it uncaged when `MICA_TEST_UNCAGED_CORE` is set (still through the proxy). Release builds ignore the variable; the tests that look at the cage or the proxy run the real microloop in its cage.
- **A provider on a Unix socket (a test facility).** An `api-url` of `http+unix://<percent-encoded socket path>/<request path>` lets the tests serve their fake model on a socket, so a turn runs in a sandboxed test run (`docs/testing.md`). It exists only in a build with the cargo feature `microharness-core/unix-endpoint`, which also needs microloop built with its `microloop/unix-endpoint`; no shipped build has either, and without it the core's start is refused, naming the feature (`cores::cage::unix_endpoint_command`). With it, the micro core for such a provider runs uncaged (the cage allows no socket but the toolbox's), with no proxy variables, and no proxy is needed; no provider-host rule is derived for the URL, as it has no host. `MICA_TEST_NO_PROXY`, read only by that build, makes the session start no proxy and say nothing of it

- **Thinking.** With `anthropic_thinking` set, microloop sends it as the request's `thinking`. A turn that thinks carries two extra keys in its `assistant` entry's `native` object:
  - `anthropic_content`: the turn's content blocks in stream order, thinking and redacted thinking kept verbatim (signatures included), tool calls by id only
  - `thinking_prefix`: a fingerprint of the system prompt and tools the turn ran under; the thinking goes back to the API only while it still matches (Anthropic's preserved-thinking rule)
- Compaction strips `thinking_prefix` from the turns it keeps, and OpenAI requests drop both keys. `native` is opaque to everyone but microloop: microharness stores it and never reads it, and the replay leaves it out.
- **An `assistant` entry carries its request's usage.** The micro core sends the `usage` event just before it files the reply, so the harness (`cores::link`, `with_usage`) keeps the latest `usage` and adds it to the next `assistant` entry as `usage`: an object of the figures the provider reported, named as the wire's `usage` event names them (`input`, `cache_read`, `cache_created`, `cached`, `output`, `reasoning`, `latency_ms`, `ttft_ms`; a field the provider did not report is absent, and an event that reported none adds no `usage`). One usage serves one reply. The replay is the entry as filed (it leaves out only `native`), so a front end reloaded after a restart has each request's figures beside its `at`, as the live turn had them. A core that sends no `usage` event (the claude core) leaves the entries without one. A reader ignores a field it does not know, so the context rebuild is unchanged.

## microclaude

microclaude is a translator between the core protocol and Claude Code's stream-json. It
spawns one long-lived `claude -p` per conversation, inside a seatbelt:

```
claude -p --input-format stream-json --output-format stream-json --verbose
       --include-partial-messages
       --tools "" --strict-mcp-config --mcp-config <nanomcp only>
       --setting-sources "" --allowedTools mcp__mica --system-prompt <mica prompt>
```

- **No built-in tools.** `--tools ""` turns them off. All tools come through MCP.
- **Partial messages.** `--include-partial-messages` adds the API's stream events to the output, so microclaude can tell exactly when each reply ends.
- **Lockdown.** `--strict-mcp-config` ignores other MCP configs. `--setting-sources ""`
  loads no settings files at all, so there are no hooks and no `.mcp.json`: `-p` would
  load those without a trust prompt. Claude's working dir is an empty
  `$(microspace-config)/claude/work` (`.microspace/claude/work`, or an anonymous session's state dir's), so no `CLAUDE.md` gets picked up. `--bare` can't be used: it
  refuses OAuth, so it can't use the subscription.
- **Auth.** Claude uses its own login on this machine, so the cage lets it read and write
  `~/.claude*` and read (not write) the login keychain. There is no token mode: with a token, going
  straight to the Messages API (the micro core) is simpler.
- **Login refresh.** The cage can't write the keychain, so a refresh inside it lands in
  `~/.claude/.credentials.json` instead, and the keychain keeps a refresh token the refresh
  just revoked. So the rules never allow `platform.claude.com`: an expired login then fails
  the request cleanly (401), and microclaude refreshes the login *outside* the cage with a
  one-word `claude -p` (no tools, MCP servers, settings or session), starts Claude again on
  the same session and sends the turn again. If that refresh fails too, the turn fails
  and the user is told to run `claude auth login`.
- **Quiet.** `DISABLE_AUTOUPDATER=1`, `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1`.
- **Network.** Claude's seatbelt allows only the session proxy (`fx-microproxy`), which enforces the
  core rules. `api.anthropic.com:443` is fixed among them, so no `[toolbox]` rule is needed; the global config still
  allows `api.exa.ai` for web-search, for the tools.
- **Tools.** Claude spawns **fx-nanomcp** (crate `nanomcp`, its own repo, fx-nanomcp) inside its cage. It
  relays MCP from stdio to the toolbox's Unix socket. The toolbox itself runs outside
  Claude's cage, because seatbelt can't nest `sandbox-exec`, and because the toolbox needs
  the gates and credentials that live outside.
- **Transcript.** Claude's session is the model's real context. The conversation dir holds `claude-session` (the session ID, and whether it has started); microclaude reports each turn's text, tool calls and tool results as `entry` messages, and microharness records them like microloop's. Resume uses `--resume <id>`.
- **Interrupt.** An `interrupt` control request on `claude -p`'s stdin (not SIGINT, which
  kills the process). Claude then sends MCP `cancelled` for the in-flight tool call.
  microharness also cancels in-flight tool calls over control, as a backstop.

### Known limits

- Stdio MCP tool calls idle for 30 minutes are dropped. Raise
  `CLAUDE_CODE_MCP_TOOL_IDLE_TIMEOUT`, or send progress notifications.
- Claude Code truncates large MCP results. The toolbox caps output so both cores truncate
  the same way.
- Image MCP results work. PDF results are unclear.
- The socket sits in a private 0700 run dir under the temp dir, and a client's first line
  must carry the per-session token (`MICA_TOOLBOX_TOKEN`). The toolbox strips the token
  from every tool child's environment, so a tool cannot use it to connect.
- The cores and the sandboxed tools have separate allowlists (the core listener and the tools'
  listener), so tools reach the provider hosts only if a `[toolbox]` rule allows them.

## Spike findings

Tested with Claude Code 2.1.236, `claude -p` in stream-json mode, built-ins off and one stdio
MCP server (scripts in `tmp/spike/`).

| Question                         | Result                                                                                                                                                                                                                                      |
| -------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Several turns in one process     | Works. Each user message on stdin runs one turn and ends with a `result` event.                                                                                                                                                             |
| MCP tools                        | Work. Tools need `--allowedTools mcp__<server>` or `-p` denies them.                                                                                                                                                                        |
| Matching tool calls              | `tools/call` carries `_meta["claudecode/toolUseId"]`, the same ID as the `tool_use` block. Use it as the call ID.                                                                                                                           |
| `/compact`                       | Works as a plain user message. Emits `system/status` (compacting), `system/compact_boundary`, then a `result`. Context survives.                                                                                                            |
| Interrupt via control request    | `{"type":"control_request","request_id":…,"request":{"subtype":"interrupt"}}` on stdin works. The process stays alive, the turn ends with `result/error_during_execution`, and the MCP server gets `notifications/cancelled`. **Use this.** |
| Interrupt via SIGINT             | Ends the turn, then the process exits. No MCP `cancelled` is sent. Don't use it.                                                                                                                                                            |
| Resume                           | `--resume <session id>` in a new process keeps the session ID and the context.                                                                                                                                                              |
| Fresh `CLAUDE_CONFIG_DIR`        | Not logged in: the keychain login is tied to the default config dir. So microclaude keeps Claude's default config dir.                                                                                                                      |
| Inside Claude Code's own sandbox | Not logged in either: the keychain isn't reachable.                                                                                                                                                                                         |

Other events seen: `system/init` (once per turn, lists tools, MCP status and slash commands),
`system/thinking_tokens`, `system/post_turn_summary`, `rate_limit_event`, `control_response`.
The translator can ignore these, apart from `init` and `rate_limit_event`.

Not yet tested: the 30-minute idle timeout, and running inside our own seatbelt with the
proxy. The end-to-end step covers the seatbelt.

## Implementation

Several repos, checked out side by side in `fx-agents/`. The shared crates (`microprotocol`, `microprotocol-testkit`) live in fx-microprotocol; every other repo
depends on a release tag of that repo (a `git = "file:///.../fx-microprotocol", tag = "vX.Y.Z"` workspace dependency) and builds into its own `tmp/target/`.
fx-microharness finds its cores, its toolbox and its session proxy as siblings of itself, so install them all into one
directory (`~/.cargo/bin`): releases install from each repo's published GitHub release with `fx-agents-install` (the `install-release` tool), and for development builds each repo's `install-binaries` script installs only its own binaries, so a full development install runs each of them. A dev build of
fx-microharness finds no dev cores: to try a core change end to end, install it and run the
installed fx-microharness. The exception is the test suite: its binary-level tests need the
micro core, the toolbox and the proxy beside `tmp/target/debug/fx-microharness`, so `release-gate` and `regen-goldens`
build `../fx-microloop`, `../fx-microtoolbox` and `../fx-microproxy` into fx-microharness's target dir first (`tmp/target/`, or
`tmp/target/llvm-cov-target/` for the coverage build).

| Repo             | Binary            | Crate                                       | Role                                                                                                                   |
| ---------------- | ----------------- | ------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------- |
| fx-microprotocol | (libraries)       | `microprotocol` (+ `microprotocol-testkit`) | The shared leaf: the wires, the policy, the session log, curated-script metadata, child spawning; and the test support |
| fx-microharness  | `fx-microharness` | `microharness-core` (+ `microharness`)      | A provider table picks the core. `src/cores/` holds the core link and the toolbox client                               |
| fx-microtoolbox  | `fx-microtoolbox` | `microtoolbox`                              | The tools and the sandbox authority; `--serve` (`src/serve.rs`): the long-lived toolbox                                |
| fx-microproxy    | `fx-microproxy`   | `microproxy`                                | The session proxy, a sibling of the toolbox (`microprotocol::proxy_wire`)                                              |
| fx-microloop     | `fx-microloop`    | `microloop`                                 | The micro core                                                                                                         |
| fx-microclaude   | `fx-microclaude`  | `microclaude`                               | The claude core. `--profile …` prints Claude's seatbelt profile                                                        |
| fx-nanomcp       | `fx-nanomcp`      | `nanomcp`                                   | The stdio↔socket relay                                                                                                 |

Run it from a microspace:

```bash
fx-microharness --provider claude-code-opus -
```

Or set the default for new conversations in the global config, so every front end
(macroscope included) starts them on Claude. A resumed conversation keeps the provider
it was pinned to until `/provider` moves it:

```toml
[inference]
provider = "claude-code-opus"   # a [inference.providers.*] table with protocol = "claude-code"
```

The session line names the claude-code table and its model (`provider claude-code-opus (claude-opus-5-5)`). Its session log gets every message Claude sends (`claude-message`) and every turn's result (`claude-result`), and its record holds the same kinds of entries as the micro core's: text, tool calls and tool results.

The table's `model` picks Claude's model, and its `effort` (`--effort`) Claude's effort; the prompt shows the table's name. `/context-compact` asks the core to compact: Claude
compacts its own session.

An anonymous session (`--anonymous` in a folder with no `.microspace/`; [slash-commands-design.md](slash-commands-design.md#managing-agents)) changes nothing a core does: both cores get the conversation's path, now under the anonymous state dir (`~/.local/state/fx-agents/anonymous/<slug>/convos/`), and inherit the harness's `MICA_MICROSPACE_DOTDIR`, pinned to that dir. The toolbox re-freezes the root from `--microspace` and recomputes its dotdir through fx-microprotocol's `find_microspace_dotdir`, which (from 1.73.0) gives the same state dir, so its microspace script tier and its scripts' `MICA_MICROSPACE_DOTDIR` agree.

Probing the profile with `sandbox-exec` showed that home files and the repo can't be read,
writes are limited to Claude's dirs, and direct network is denied.

Not yet verified: the 30-minute idle timeout.
