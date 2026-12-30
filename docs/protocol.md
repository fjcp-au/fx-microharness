# The JSONL protocol, version 2

`fx-microharness [NAME]` runs a session with no terminal of its own: the agent core speaks JSON Lines on stdio, and a front end (FXMacroscope, or any client) shows the session and answers its gates. This is the specification of that wire. The serde types are fx-microprotocol's `crates/microprotocol/src/ui_events.rs`; its [protocol-catalog.jsonl](../../fx-microprotocol/docs/protocol-catalog.jsonl) holds an example of every line, and a test there round-trips it through the types, so it cannot go stale; this repo's [protocol-session.jsonl](protocol-session.jsonl) is one recorded session, kept true by a test against the real binary.

`NAME` opens a conversation as on the terminal (a name, stamp prefix, slug or unique time; `-` for a new one).

The terminal UI (`fx-microscope`, its own repository) is a client of this same protocol: in a drawing session the harness's launcher runs the UI as the parent process, the core as its child on this wire, and the launcher pumps the child's lines to the console and the console's gate answers back. The core itself never links terminal code. Everything below holds for every client, except where a line is marked as the terminal UI's alone.

The core's own children speak other wires: the cores' and the session proxy's are specified in fx-microprotocol's [core-protocol.md](../../fx-microprotocol/docs/core-protocol.md), the toolbox's control link in [core-design.md](core-design.md) (the session proxy's: `fx-microproxy`: no arguments; the session's network rules as one `rules` line on its stdin, then `ready` and `report` lines on its stdout, protocol 2 --- see [the proxy wire](../../fx-microprotocol/docs/core-protocol.md#the-proxy-wire), and [the session proxy](core-design.md#the-session-proxy) for the harness's side).


## The channel

- **One JSON object per line, both ways,** UTF-8, `\n`-terminated. Every object carries a kebab-case `type`.
- **stdout carries protocol lines and nothing else,** from the first byte to the exit. The first line is always `hello`.
- **stderr is free text** for humans: a startup failure's message, a skipped client line. It is never protocol.
- **Exit codes:** `0` when the session ends (a quit, `interrupt` at the prompt, or a hang-up), `2` for a usage error (nothing on stdout at all), `1` when startup fails after the `hello` (the reason is on stderr; any startup notices were sent first).
  - **A start refused for a reason a starter can act on** exits with that reason's code, from fx-microprotocol's `StartRefusal::exit_code`, before the `hello`; the text is on stderr as before
  - `78` bad-config: the microspace's data or config didn't read or load, or the levels' assets refuse the start (a name at two levels); the text points at safe mode
  - `79` bad-provider: `--provider` or `--pin-provider` matches no provider
  - `80` bad-model: `--pin-model` matches no model, and is not a model id
  - `81` name-taken: another agent has the `--name`, or one that slugs the same
  - **Any other refusal** stays `1`; maha reads the code first, and the words only when the code is none of these
  - **`--check` exits with the same codes** when the config, `--name` or a pin refuses it, before it reports
- **Outbound:** events (what happened) and gate requests (the core is blocked, waiting on the human). Both share stdout; the core sends a gate request, then sends nothing until the gate is answered.
- **Inbound:** gate replies, `interrupt`, the replay requests (`replay`, `replay-more`), the macro harness's `harness` line, its `urgent-mail` line (mid-turn too: the text rides on the next tool result, fx-microprotocol's `docs/urgent-mail.md`), its `rename-agent` request (answered by `agent-renamed`), and its `place` request (answered by nothing).


## Versioning

The `hello` line's `protocol` is an integer, bumped only for a breaking change. Changes are additive: new message types, and new optional fields on existing ones. The meaning of an existing field never changes.

So a client:

- **skips an unknown `type`,** never fails on it;
- **ignores an unknown field;**
- **treats a missing optional field as its default** (`false`, an empty string or an empty array).

The core does the same with an unknown inbound line: it is skipped, with a note on stderr.

When a client needs to know about an addition before it can rely on it, the addition is named in `hello.features`: `editor-context` (MICA reads a `line`'s `editor_context`) `pause` (MICA accepts the `pause` reply at the `prompt` gate), `unpause` (MICA accepts the `unpause` reply there, and comes back from `away`) and `rename-agent` (MICA answers an inbound [`rename-agent`](#inbound) with `agent-renamed`; a harness sends the request only to a MICA that names it) and `stay-awake` (`meta-changed` carries `stay_awake`, and while it is true MICA does not go `away` on `pause` or blank Enters; a harness need not send `pause` to such an agent) and `place` (MICA reads an inbound [`place`](#inbound) request; a harness sends it only to a MICA that names it) and `harness-event` (MICA reads an inbound [`harness-event`](#inbound) and shows its note to the model; a harness sends it only to a MICA that names it), `stop-pending` (MICA reads an inbound [`stop-pending`](#inbound) and refuses the calls that have not started) and `agent-command-target` (since mitp 8.17.0: MICA reads `by` on a `harness` line and runs a sent `/provider`, `/model` or `/tier` past the limit's hold; docs/agent-command.md) and `mail-in-prompt` (since 114030: MICA reads a mail nudge's `mail_ids` itself and shows the mail in the turn; a macro harness puts `mail_ids` on a nudge only for a MICA that names it; fx-microprotocol's `docs/mail-in-prompt.md`) and `agent-shells` (since mitp 8.11.0: MICA's toolbox holds the agent's shells over the shell link; named only when the toolbox takes the link, and answered with `agent-shells` in the `harness` line; fx-microprotocol's `docs/agent-shells.md`) and `prepare-cold` (since 133819, mitp 8.35.0: MICA answers an inbound `prepare-cold` with `prepare-cold-result`; a harness sends it only to a MICA that names it; fx-microprotocol's `docs/prepare-cold.md`).

A client refuses a `hello` whose `protocol` it does not know.

- **Version 2** changed `history`: it carries a whole entry of the conversation record, of any kind, rather than a role and a text, and the replay ends with `history-done`. The record itself (segment files, entry kinds, the context rule, compaction) is specified in [segment-format.md](../../fx-microprotocol/docs/segment-format.md). Everything else in version 1 is unchanged.


## Session shape

```text
hello                            "protocol":2
notice*                          startup warnings, and any refusal of the conversation
provider-changed                 the provider in use
conversation-changed             the starting conversation
cwd-changed                      its working directory
agent-progress                   its own progress, when it has one (and none, when it has not)
limit                            only when it is stopped by a usage limit (or to take one back)
meta-changed                     its meta, whole: "starred", "stay_awake" (false sent as such)
notice                           "Resumed N entries from ...[, M earlier ones left out]", when the segment has entries
history-begin                    "reason":"start"; then, the replay:
history*                         the last entries of the current segment, capped, oldest first
history-done                     "omitted": the entries not sent (always sent, even for a fresh conversation)
loop:
  title {idle | away}
  prompt                         <- line | quit | interrupted | interrupt
  entry                          the submission, as filed (a line that files nothing sends none)
  ... events of the turn, the $-escape or the slash command,
      with approve / reply gates inside a turn, and the shell gate
      for a $-escape the front end runs; cwd-changed when a
      run-shell cd moves the working directory; entry for a
      $$ transcript and for a retract ...
  on a switch:  with no container, MICA re-executes onto the agent on the same pipes: a new hello,
                then that agent's start (history-begin "reason":"start" ... history-done)
at any time, mid-turn included:
  <- replay | replay-more        answered with a replay (history-begin ... history-done);
                                 after a replay, the kept usage-limits and the limit (if stopped) again, and a
                                 running call's tool-output tail
  <- rename-agent                from a macro harness: rename this agent; answered at once with agent-renamed (at the
                                 prompt the rename is applied first, mid-turn it is held for the prompt: pending)
  <- prepare-cold                from a macro harness before an install: {hashes} of the installed build; answered with
                                 prepare-cold-result (skipped at once on the same hashes, else when the prompt loop
                                 comes round: compacting, then compacted or failed, or skipped)
  <- harness                     first, from a macro harness: what it does with these events (no answer)
  <- urgent-mail                 from a macro harness, text and ids (no answer): the text is added to the next tool
                                 result of the running turn, with a warning notice naming the ids; a second one
                                 before then replaces the text and keeps both sets of ids; a turn's start or end
                                 drops one still waiting (so a line that arrives just as a turn starts waits
                                 for the end-of-turn nudge: the mail is unread, nothing is lost)
  open-file-viewer               /file-view: the harness starts a viewer (only after a harness line naming viewer)
  open-file-editor               /file-edit: the harness starts an editor (only after a harness line naming editor)
  <- editors                     from a harness offering editor: the files open in editors (no answer)
notice "Bye"                     the session ends (a quit, or a hang-up at the prompt)
conversation-deleted             or it ends because its conversation was deleted (only after a harness line naming
                                 conversation-deleted): the last line, then MICA exits 0
restart-requested                or it ends because /restart asked the harness to relaunch it (only after a harness
                                 line naming restart-requested): the last line, then MICA exits 0
switch-requested                 or it ends because /agent X or /agent-new hands the agent to a new MICA (only under
                                 a container offering switch-requested): the last line, then MICA exits 0
```

**A replay is sent whole.** Nothing comes between its `history-begin` and its `history-done` but `history` lines: MICA holds any live event until the replay is over, so a relay can route the bracket as one piece. No replay re-sends state or gates: the conversation, provider, working directory, title and an open gate request are last-value events, sent once as they change. The exceptions come after a `replay`'s `history-done`: [`usage-limits`](#usage-limits), sent again since it may have come long before the watcher attached, and a running call's [`tool-output`](#tool-output) tail.

The [recorded session](protocol-session.jsonl) shows one real run: startup, a `$$` escape, a turn and the quit.


## Outbound events

Events say what happened, not how to draw it. The fields marked as hints say how the terminal draws a line; a front end may follow or ignore them.

### `hello`

```json
{"type":"hello","protocol":2,"version":"1.76.0"}
```

The first line of every session. `version` is the MICA build. `features` (an array of strings; see [Versioning](#versioning)) is omitted while empty.

`ui` is the one optional field: the terminal UI's settings, sent to the client on this stdio (the launcher's child, whose client draws on the core's own host's terminal; Macroscope and every other client may ignore the field).

```json
{"type":"hello","protocol":2,"version":"1.41.0",
 "ui":{"prompt_template":"{time} mica ","tab_title_template":"mica: {activity}","alert_sound":"",
       "microspace":"/Users/alice/Development/fx-microharness","history_file":".../readline-history",
       "completions":["provider","agent-new","agent","rename"],
       "arguments":{"provider":["default","anthropic"],"rename":["current","engineer"]}}}
```

An anonymous session (`--anonymous` in a folder with no `.microspace/`; [functional-design.md](functional-design.md)) adds two fields: `"anonymous": true`, and `dotdir`, the absolute path of its anonymous state dir (`~/.local/state/fx-agents/anonymous/<slug>`), where its conversations live (`<dotdir>/convos/`). Every other session omits both, so absent means a real microspace, whose dotdir is `ui.microspace` + `/.microspace`. A client shows an anonymous session as a plain folder.

```json
{"type":"hello","protocol":2,"version":"1.71.0",
 "ui":{"microspace":"/Users/alice/Notes", "...": "..."},
 "anonymous":true,"dotdir":"/Users/alice/.local/state/fx-agents/anonymous/Users-alice-Notes-3b1f0c2a9d8e7f65"}
```

`proxy` is the session proxy's ports, as its `ready` names them (`ProxyPorts`): `port`, the enforcing listener, and `open_port`, the open one, each omitted when the proxy has none; `proxy` is omitted when no proxy runs. A harness that runs shells hands them on (fx-microprotocol's `docs/shells.md`): without them a shell has no network. MICA starts the proxy quietly before the `hello` so it can name the ports, and says what it found (a failure, a missing proxy) among the startup notices after it.

```json
{"type":"hello","protocol":2,"version":"1.91.0","features":["editor-context","pause","unpause","rename-agent","stay-awake","place","harness-event"],"proxy":{"port":50123,"open_port":50124}}
```

`fenced_links` (since mitp 8.10.0; fx-microprotocol's `docs/nofollow.md`) names the path-only links this process's sandboxed processes fence; it is left out while empty.

- **None in the first `hello`:** it goes out before the toolbox has said it fences them (`self-loaded-links`)
- **A second `hello`** follows once the toolbox has said so, naming them; the harness counts them as fenced from that line on

`agent-shells` is in the first `hello` when the toolbox takes the shell link: MICA asks the toolbox's `--features` before it says `hello` ([core-design.md](core-design.md), the shell link).

The values are the host handover's: the prompt and tab-title templates unsubstituted, the alert sound's path (empty for none), the microspace and the readline history file as paths, and the slash commands' names for tab completion (`completions`: every command, then the short forms such as `rename`). `arguments` (omitted while empty) maps a command to the values its first argument may take, as MICA knows them at the `hello`: `default` then the names for `provider`, `model`, `tier` and `claude-account`; `all` then the agents for `emergency-on` and `emergency-off`; `current` then the agents for each command that takes one, and `/agent`'s verbs before them; an agent started later shows up at the next `hello`. Session state --- the conversation, the provider, the context fill --- never comes this way: it arrives on the wire as events. A `/config` reload re-sends the `hello` with fresh values.


### `notice`

```json
{"type":"notice","text":"[WARNING: careful]","voice":"harness","blank_after":false,"separate":true,"severity":"warning"}
```

One status line from the harness: a warning, an error, `[interrupted]`, a slash command's output, the `$$` "added to the conversation" note.

- `severity` says how serious the line is, for a client that styles or filters by it: `info`, `warning` (something to look at; the session carries on: a `[WARNING: ...]`, a refused switch to a conversation in use, a denied network request) or `error` (something failed: an `[ERROR: ...]`, a core or toolbox failure, a conversation that cannot be opened). Omitted when `info`, so a line without it is `info`; a value a client does not know also reads as `info`. The text still says the same thing in words, so a client can ignore the field. Only the live event carries it: a notice replayed in `history` has none.
- `voice` is `harness` for the harness speaking (the terminal draws it green), or `plain` for a plain status line about the model's reply.
- `separate` is a hint: the terminal puts a blank line above. It is omitted when false.
- `blank_after` is a hint: the terminal puts a blank line below.

### `answer`

```json
{"type":"answer","text":"Done."}
```

The model's finished reply, Markdown, whole. It is sent once, at the end of the reply.

### `answer-delta`

```json
{"type":"answer-delta","text":"Done.\n\n| file "}
```

The next piece of the reply while it streams, for a client that shows it as it arrives. Optional: the whole `answer` still follows, so a client that skips these loses nothing; concatenated, a reply's deltas are its `answer`. A core sends them only once it streams them (the agent forwards whatever its core sends); a run-slash-command capture keeps the whole `answer` only.

- **Grouping.** A run of deltas belongs to the next `answer`, and that `answer` closes the run: its text is the run's text concatenated. A turn can hold several runs, each closed by its own `answer` (one core sends an `answer` per text block of a reply, another one per model response); other events, such as tool banners and thinking dots, may come between runs but never inside one; a `thinking-delta` may come inside a run, and neither closes nor splits it.
- **Every run is closed.** A core closes every run it starts with an `answer`, so it must not stream text it will not send as an `answer` (a text block it drops as whitespace-only, say).
- **Unclosed runs.** The one exception is a reply that is interrupted or fails mid-stream: its deltas arrive with no `answer`. When the turn ends (the next `prompt`, after an `[interrupted]` or error `notice`) with a run still open, a client keeps the streamed text as a partial reply or drops it, as suits its UI; the partial text is never recorded in the conversation.
- **The `answer` wins.** A client that drew the deltas replaces their text with the `answer`'s when it arrives (to align tables, say).

### `history-begin`

```json
{"type":"history-begin","conversation":"2026-10-30-151200+1100","reason":"more","tag":"scroll-1"}
```

A replay starts: only `history` lines follow, up to `history-done`.

- `conversation`: the stamp of the conversation replayed (empty when there is none)
- `reason`: why it was sent, and so what a client does with what it held before:
  - `start`: the session started
  - `switch`: no longer sent (a switch hands the agent to a new MICA, whose replay is a `start`); an older MICA sent it after a mid-session switch
  - `request`: an inbound `replay` asked for it
  - `more`: an inbound `replay-more` asked for older entries: prepend them

  The first three are whole replays: clear, then draw. A reason a client does not know reads as `request`.
- `tag`: the inbound request's own `tag`, echoed (omitted when empty), so a relay can send the replay to the watcher that asked

### `history`

```json
{"type":"history","entry":{"kind":"user","seq":2,"at":"2026-10-30T15:12:04+11:00","text":"Which tests cover the proxy?"}}
```

One entry of the current segment, replayed so a client that did not watch the earlier sessions can draw the conversation as it was.

- `entry` is the entry as it is in the segment file, with two differences: `native` is left out, and a tool output string over the field cap is cut (see below). The kinds and their fields are in [segment-format.md](../../fx-microprotocol/docs/segment-format.md#entries).
- **Sent inside a replay only,** in file order, between `history-begin` and `history-done`. There is a replay:
  - at session start (`start`): a new session, a macrospace opening its sessions, a restart; right after the "Resumed" notice
  - on request (`replay`, `replay-more`), at any time, mid-turn included: a `replay` holds every entry filed so far, the running turn's included

  A fresh conversation gets no `history` line, only the bracket. A `/config` reload sends nothing.
- **`replay-more`** sends the entries before the one whose `seq` is `before`, the last `count` of them (absent or 0: `replay-entries`), under the same tail rule and field cap. It never reaches into an earlier segment.
- **The entry cap.** Only the last `[agent] replay-entries` entries are sent (default 300; 0 sends none). The tail never starts inside an assistant turn: if it would start on a `tool_call`, `approval` or `tool_result`, it moves back to that turn's `assistant` entry, so it can run a few entries over the cap. The `compaction` entry gets no special treatment: past the cap, it is left out like any other.
- **The field cap.** It applies only to tool output:
  - `tool_result.content`
  - `shell.output`
  - any string at any depth inside `tool_call.arguments`

  Such a string over `[agent] replay-field-bytes` bytes (default 4096; 0 cuts nothing) is cut to its start and its end: its first half-cap bytes, then `\n[... N bytes left out ...]\n`, then its last half-cap bytes, each cut on a UTF-8 character boundary. No other field is ever cut: `user.text`, `assistant.text`, `compaction.summary` and `notice.text` are the readable conversation, and small next to tool output. A cut entry gets two extra fields:
  - `truncated`: `true`
  - `original_lengths`: each cut field's original length in bytes, keyed by its JSON Pointer within the entry (`/content`, `/output`, `/arguments/new_string`)
- The caps apply only to the replay. The segment on disk stays complete, and so does the core's `load` ([core-protocol.md](../../fx-microprotocol/docs/core-protocol.md#the-core-protocol)). Every session gets the same caps: MICA does not tell local from SSH.
- A client skips an entry `kind` it does not know, as it skips an unknown `type`.
- A client draws what arrives. MICA has already applied the rules: which segment, and which entries. A `retract` entry is replayed like any other, and a client may use it to mark the entry it names.

A cut entry (the field cap at 4096; the middle of `content` elided here):

```json
{"type":"history","entry":{"kind":"tool_result","seq":18,"at":"2026-10-30T17:33:41+11:00","call_id":"toolu_01G","tool":"run-shell-unsandboxed","ok":true,"content":"cwd: /Users/alice/src/demo\nexit code: 0\n...\n[... 3227 bytes left out ...]\n...\ntest result: ok. 200 passed; 0 failed; 0 ignored\n","truncated":true,"original_lengths":{"/content":7323}}}
```

### `history-done`

```json
{"type":"history-done","omitted":14}
```

The replay is over: it ends every replay, after the last `history` line. At session start it comes before the first `title`.

- `omitted`: how many earlier entries of the segment were not sent, because of the entry cap. `0` when the whole segment was sent; for a `replay-more`, the entries still before the ones sent (`0`: the client has the segment's start).
- Always sent, even when no `history` line came before it (a fresh conversation, or `replay-entries` 0), so a client can wait for it.

### `entry`

```json
{"type":"entry","entry":{"kind":"user","seq":22,"at":"2026-10-30T17:35:20+11:00","text":"Push it.","context":"[cwd: $/]"}}
```

An entry MICA just filed that no other live event shows, with its `seq`, capped and without `native` as a replayed one is:

- `user`: the human's submission, as filed: `text` is the human's words alone and `context` (absent when empty) the harness's own lines for the turn (the `[session: ...]`, `[now: ...]` and `[cwd: ...]` lines and the editor's, and a restart note), right after the `prompt` gate's `line` and before the turn's first event
- `shell`: a `$$` transcript, as filed, before the "added to the conversation" notice
- `retract`: the withdrawal of an entry, naming its `seq` in `of`

Every watcher, the sender included, draws the submission from this event; with `seq`, a client can match it against a later replay. A slash command, a `$` line and an empty submission send none. The other kinds have live events of their own (`answer`, `tool-banner`, `tool-result`, `approve`, `notice`) and are never sent this way. A client skips a kind it does not draw.

### `thinking-delta`

```json
{"type":"thinking-delta","text":"Weighing the two options "}
```

The next piece of the model's thinking while it streams, plain text, for a client that shows the model's output as it arrives.

- **Optional.** No whole version follows; a client that skips these loses only the model-output view.
- **Live only.** The harness never writes it to the log, the conversation or a replay, and a run-slash-command capture drops it.
- **A core sends it** as the model streams its thinking; a core with no thinking text sends only `thinking-dot`.

### `thinking-dot`

```json
{"type":"thinking-dot"}
```

Progress while the model streams: one per thinking echo. It carries no content.

### `tool-banner`

```json
{"type":"tool-banner","name":"RUN SHELL","args":"cargo test","attention":"stop"}
```

A tool call is starting. `name` is the bracketed label, `args` the arguments as shown (possibly multi-line). `attention` is `plain` (a sandboxed call), `stop` (unsandboxed or gated: stop and look) or `warn` (an ungated unsandboxed runner: noted, not alarming).

Optional fields carry the call itself, for a front end that expands it; all are omitted when the banner is not a model's tool call:

- `tool`: the tool's base name (`edit-file`, `run-shell`, a curated script's own name), from 3.49.0, and `attention` says whether it runs on the host; a call of an old `-unsandboxed` name is now refused, and its record keeps the name called. Records from before 3.49.0 may carry a twin name (`run-shell-unsandboxed`). `name` stays the display label.
- `arguments`: the call's arguments as the harness normalised them: the model's own, without `unsandboxed`. Credentials the harness injects (web-search's key) are never in it.
- `sandboxed`: where the call runs, as the audit's `sandboxed` (mitp 7.16.0)
  - `false` on the host: a call given `unsandboxed: true`, or a tool that always runs there (a safe or reported script, `chrome-*`, `render-web-page`)
  - `false` also for a tool that moved into the toolbox (the agents' tools, `set-pacing`, the macro lines, the human tools, the commands): it only asks the harness, so it runs outside the sandbox ([tools-design.md](tools-design.md#the-toolbox-built-ins-asks))
  - `true` in the sandbox, and for the harness's other own tools
  - The conversation's `tool_call` entry carries the same `sandboxed`, from the same check
  - A call the harness refuses draws no banner; its entry reads `true` (it ran nowhere)
  - A banner or entry without it is from an older MICA
- `call`: the call's id, which its `tool-output` and `tool-result` repeat. It is the model's own call id (`toolu_...`, `call_...`), the one the conversation's `tool_call` and `tool_result` entries carry, so a replay links a call's rows to it; a call the model gave no id gets one of MICA's (`mica-N`)

```json
{"type":"tool-banner","name":"EDIT FILE","args":"src/main.rs","attention":"plain",
 "tool":"edit-file","arguments":{"path":"src/main.rs","old_string":"fn old","new_string":"fn new"},"call":"toolu_01Xa","sandboxed":true}
```

### `tool-output`

```json
{"type":"tool-output","call":"toolu_01Xa","stream":"stdout","text":"   Compiling foo v0.1.0\n"}
{"type":"tool-output","call":"toolu_01Xa","stream":"stderr","text":"warning: unused import\n","dropped":20480}
{"type":"tool-output","call":"toolu_01Xa","stream":"stdout","text":"test a ... ok\n","tail":true}
```

A running call's output as it arrives, for display only: a front end shows it while the call's row is expanded, and drops it at the call's `tool-result`. The model's result is unchanged, and nothing of it is recorded. The spec is fx-microprotocol's `docs/tool-output.md`; what MICA sends:

- **Which calls:** `run-shell` and the curated scripts, sandboxed or not; the built-ins send none
- `call`: the banner's; `stream`: `stdout` or `stderr`, in arrival order
- `text`: the new output since the call's last `tool-output`, ANSI escapes stripped, `\r` kept (a progress bar redraws its line)
- **At most 4 a second per call:** output in between is coalesced. Over the rate the newest stream's text goes, and `dropped` counts the bytes skipped before it (omitted when none)
- **`tail: true`:** after a `replay`'s `history-done`, each running call's last 16 KiB, its first line marked `tail` (replace what you hold), the rest following
- **No `tool-output` after the call's `tool-result`.** Not in a replay's bracket, and never replayed once the call has ended

### `tool-result`

```json
{"type":"tool-result","tool":"run-shell","ok":false,"summary":"exit code 101","call":"toolu_01","output":"exit code 101\n..."}
```

The call the last `tool-banner` announced has ended; `call`, when present, is the banner's. Calls run one at a time, so the result belongs to the banner before it (a gate, a question or activity events may come between them). Sent once per model tool call, including one that was refused at its gate or cut short; a call that fails before it shows a banner (an unknown script, a bad argument) still gets one.

- `tool`: the canonical name, as in the banner's `tool`.
- `ok`: false when the result is an error, a declined or interrupted call, or a runner's non-zero exit code.
- `summary`: one short line, never the output: the runner's `exit code N`, a held shell's `exit status N` (then `ok` is false), or else the first line of the result, cut at 120 characters.
- `output` (since mitp 7.18.0): the text the model got for the call, for a client's details pane (design: fx-agents-arch `docs/2026-12-02-tool-details-pane-design.md`, item 131708)
  - It is the text after the re-read stub, the rule text and an urgent-mail line are added (`link.rs`, the one emit point), not the tool's raw result
  - A text longer than `[agent] replay-field-bytes` is cut to its first and last halves of that, as a replay's `tool_result` content is (`events::tool_result_output`, mitp's `replay::cut`); 0 cuts nothing
  - Left out when empty
- `output_bytes` (since mitp 7.18.0): the full length of that text in bytes, only when `output` is cut.

### `activity-event`

```json
{"type":"activity-event","text":"runs: cargo test","narration":true}
```

A one-line summary for an activity feed: what a tool call does, a compaction's result. A finished reply is echoed as `AI: <its text>`.

- `narration` is `true` on a line that only narrates the call its `tool-banner` just announced: the one the file and web tools, `run-shell`, the script runners, the slash tools and `ask-human` send straight after their banner (`runs: ...`, `reads ...`, `asks: ...`). A client that draws the banner can drop these lines. Omitted when false: every other activity event (`AI: ...`, compaction results, script-loading warnings, network-proxy lines) is unmarked.

### Network reports: the `net` field

```json
{"type":"activity-event","text":"net: DENIED uploads.github.com:443 --- denied by the sandbox network rules: ...","net":{"call":"toolu_01G","verdict":"denied","host":"uploads.github.com","port":443,"rule":"{ action = \"allow\", op = \"network\", host = \"uploads.github.com\", port = 443 }","reason":"denied by the sandbox network rules: ..."}}
```

A proxy `warning` report (a non-fatal failure mid-session) shows as `net: WARNING host:port --- reason` (host and port when known) with the verdict `warning`.

Each session-proxy report is sent as a `notice` and an `activity-event` (the `net: ...` lines). Both carry the report as `net`, and so does the `notice` entry that records it (live in `entry`/`history`, and in the segment file). A client that does not know the field draws the text as before.

- `call`: the id of the tool call that made the request, as the `call` on that call's `tool-banner` and `tool-result`. A report is the running call's, or the call that ended under half a second earlier (its last reports can be read just after its result). Omitted outside any call: a core's own traffic, a `$` run. With the claude core, a call's reports can come before its `tool_call` entry in the record, so a client attaches them by `call`, never by order.
- `verdict`: `allowed`, `denied` or `fatal` (the proxy's own failure); a value a client does not know reads as a proxy message.
- `host`, `port`: the request's endpoint (omitted on a `fatal`).
- `unsandboxed`: `true` for an unsandboxed child's request (omitted when false).
- `rule`: on a denial that no allow matched, the rule that would allow it, as an inline TOML table to paste into a `[toolbox] rules` list. Omitted on any other report.
- `reason`: the proxy's reason, as in the text (omitted when empty).
- `count`: on a count line (`... × N`), N: the run's total, the first report of the run (already sent, without `count`) included. A run is one call's: the same report for another call starts a new one.

The field is fx-microprotocol's `ui_events::NetReport` (from 1.90.0; its [network-reports.md](../../fx-microprotocol/docs/network-reports.md)).

### `progress` and `progress-done`

```json
{"type":"progress","text":"Compacting... "}
{"type":"progress-done","text":"done.","blank_after":false}
```

An operation that takes a while opens a line with `progress`; `progress-done` completes it: the terminal appends its text to the same line. Compaction is the one user today.

### `title`

```json
{"type":"title","activity":"idle"}
```

The session's activity, which the terminal shows in its tab title. The core sends three values:

- `idle`: before each `prompt`. The core waits on the human.
- `away`: before the `prompt` that follows three empty submissions in a row --- the human pressed Enter and walked off.
- `working`: a turn started (a submission, or a bare Enter resending the conversation), or a `$`/`$$` escape started.

The other two values the core never sends: the gate requests are the signal, and a front end sets them for itself (the terminal UI does, for its tab):

- `approval`: an `approve` request is up.
- `question`: a `reply` request is up.

An optional `step` (mitp 7.15.0) says what the activity is doing; MICA sends one value:

```json
{"type":"title","activity":"working","step":"compacting"}
```

- `compacting`: a compaction runs (the idle one, the cold gate's Compact first, `/context-compact`, or one the core starts in a turn); every `working` title sent meanwhile carries it
- When it ends, a `working` title with no `step` clears it; an `idle` or `away` title never has one

### `blank-line`

```json
{"type":"blank-line"}
```

A hint: the terminal's blank line between the human's submission and the model's output.

### `conversation-changed`

```json
{"type":"conversation-changed","id":"ui-split","stamp":"2026-10-17-101010+1100"}
```

The current conversation, by its short ID and its stamp: sent at startup, and again when a command switches or starts one (including the new conversation after a refused one). An empty `id` is valid (no conversation yet).

- `id`: the short ID, the conversation's slug when it has a name (`ui-split` for `2026-10-17-101010+1100-ui-split`), or else its stamp's time (`101010`). It is what the human types to switch to it. The terminal shows its own display name instead (`new-agent`, a file agent's path); a client gets those from the listing's `name`, which mitp 7.0.0 fills for every agent (before that, an unnamed agent's `name` is empty). It is not unique (the same time on different days) and it changes on a rename, so a client should show it, not save it.
- `stamp`: the conversation's stamp, `YYYY-MM-DD-HHMMSS±HHMM`. It is unique and survives a rename: a client that reopens the conversation later saves the stamp and launches `fx-microharness <stamp>`. Omitted when there is no conversation (an empty `id`).

### `agent-progress`

```json
{"type":"agent-progress","progress":{"done":3,"total":7,"label":"tests","at":"2026-11-22 13:20:00+08:00"}}
{"type":"agent-progress"}
```

The agent's own progress (its `set-progress` tool), as fx-microprotocol's [agent-progress.md](../../fx-microprotocol/docs/agent-progress.md) defines it: `progress` absent when there is none. A last-value event: sent straight after `cwd-changed` at startup and on every switch (so a switch to a conversation without one clears it), and again on every change: a set, a clear, the clear of a finished bar at the turn's end, the drop of a stale one at a start.

- The value is kept in the conversation's `meta.json` (key `progress`), so a restart and a resume announce it again; a value older than a day is dropped at a start or a switch.
- The harness's own: one from a core is dropped (`events::from_wire`), and the terminal UI draws nothing.

### `limit`

```json
{"type":"limit","limit":{"kind":"window","source":"claude-subscription","account":"work","window":"five_hour","resets_at":1800001800,"since":"2027-01-15 07:55:10+00:00","beacon_to":"arch/x"}}
{"type":"limit"}
```

The agent is stopped by a usage limit (mitp 6.6.0, `microprotocol::limits`: the `Limit` fields, flattened with `since` and `beacon_to`), or, bare, is not limited. A last-value event: sent when the agent enters the state (so a row shows it at once; a second one follows with `beacon_to` when the beacon's mail has gone, and the last one is the one that stands), again, unchanged, when a turn meets the same limit (no notice, no beacon), so the harness knows the turn did not end answered (when it is sent: mitp's `limits.md`, "The `limit` event"), on the bare form when it lifts, after a `replay` (so a late watcher learns of a limit), and at a start or a switch when there is a limit to tell or one to take back. A session that never had a limit sends none: not limited is the default. See [functional-design.md](functional-design.md), stopped by a usage limit.

- `since`: when MICA first saw this limit, local time with its offset; `beacon_to`: the address the beacon went to, absent when none went.
- `account` (`Limit.account`, fx-microprotocol's nb-mitp-1): the Claude account the agent was running on when the limit hit, by its name in the record. MICA sets it when the limit enters the state, from the account it last sent the core in `provider-changed` (`inference::last_account`), for a `claude-subscription` limit only: absent for any other source and for a lone `default` account (`provider-changed` names none then either), and a core's own value stands. It is no part of the limit's key, but the same key on another account is a new limit, with that account. The saved state (`limited.json`) keeps it, so a replay and a resumed conversation give it back, even once it is no longer the active account: the macro harness then tries the agent at once, and the try resends the cut turn ([context-and-usage-design.md](context-and-usage-design.md)).
- The harness's own: not recorded in the conversation. A core's `limit` event is dropped (`events::from_wire`); a core reports a limit on its `turn_end` (`limit`, `outcome` stays `failed`), which MICA reads. The terminal UI draws nothing for the event (the notice MICA also emits says it in words).

### `meta-changed`

```json
{"type":"meta-changed","starred":true,"stay_awake":false}
{"type":"meta-changed","starred":false,"stay_awake":true}
```

The agent's meta, as fx-microprotocol's [star-agents.md](../../fx-microprotocol/docs/star-agents.md) defines it: the whole state every time (`starred` and `stay_awake`, `false` sent as such, so a switch clears the flags of the conversation left). Sent straight after `agent-progress` at startup and on every switch, and on every `/star-on`, `/star-off`, `/stay-awake-on` or `/stay-awake-off` that changes a flag (`conversation::announce_meta`). `stay_awake` is `"stay-awake": true` in `meta.json`: while it is set MICA answers `pause` and blank Enters with the prompt and no `away` (`title`), and prints `[stays awake: /stay-awake-off to let it sleep]` on the third blank Enter; the word for `away` in front ends and in `list-agents` is asleep. The star is saved in `meta.json` whatever the harness does with the event.

- The harness's own: one from a core is dropped (`events::from_wire`), and the terminal UI draws nothing.


### `cwd-changed`

```json
{"type":"cwd-changed","cwd":"docs","home":"."}
```

The current conversation's working directory, relative to the microspace root: `.` for the root itself, otherwise a `/`-separated path with no `.` or `..` parts and no leading or trailing `/` (the form is fx-microprotocol's [working-directory.md](../../fx-microprotocol/docs/working-directory.md)). Sent straight after every `conversation-changed`, at startup and on every switch, and again whenever a top-level `cd` in `run-shell` moves it.

- `home` is the agent's home in the same form (`.` for the default at the root; see [agent-home.md](agent-home.md)): where each turn ends: the folder of the agent's package. It is always sent, and comes again when the package moves.
- A client shows it the way the AI is shown it: `$/` at the root, `$/docs/` below (`microprotocol::workdir::shown`).
- For an inactive conversation, the same value is in its `meta.json` as `cwd` (absent means the root).
- The AI sees it too: on each tool result's `cwd:` row, and with every human message, as the last line of its `context`: `[cwd: $/docs/]`. The `context` is in the record, apart from the entry's `text`, so a client that replays history shows `text` and need not strip anything. A session's first message (and the next after a provider change or a switch) has a session line first in its `context`, `[session: fx-microharness v1.65.0 (macos/aarch64), provider NAME (MODEL)]`. Every human message also carries `[now: 2026-11-18 23:41:07+11:00 (Wed)]` on the line directly above `[cwd: ...]` (the local time when it was sent). After a cut-off turn the first turn also carries a `[resumed: ...]` line (see "Resuming after a cut-off turn" in the functional design); a harness resumes by sending a `line` with `origin` `harness`, and the note rides on whichever turn comes next. The order is the restart note, the `[resumed: ...]` line, the session line, the editor's lines or `[file: ...]`, `[now: ...]`, `[cwd: ...]`. The core gets the same two fields in its `submit`, and the model sees `context` in a `<turn-context>` block after the text. A conversation filed before this has the lines inside `text` (from `\n\n[session: ` or `\n\n[cwd: ` on) and no `context`; it loads and resends as it was.

### `open-file-viewer`

```json
{"type":"open-file-viewer","path":"docs/images/concepts.svg"}
```

`/file-view` (old name `/open-file-viewer`), typed by the human or called by an agent as the `file-view` tool: show this file to the human in a viewer. The macro harness reading the events starts the viewer session; any other client skips the event. The wire is fx-microprotocol's [viewer-protocol.md](../../fx-microprotocol/docs/viewer-protocol.md) (from fx-microprotocol 1.74.0, MICA v1.73.0). The event and the command were `open-file` before fx-microprotocol 1.90.0 (MICA 1.90.0), with no alias kept.

- `path`: the file, relative to the microspace root, `/`-separated, with no `.` or `..` parts. MICA has resolved it (relative to the conversation's working directory, as its file tools do) and checked that it is an existing file inside the microspace, symlinks resolved
- `window` (112412): `true` when `/file-view --window` (the tool's `window`) asked for the viewer in a new window of its own; left out when false, so the line is as before
- **Sent only after an inbound [`harness`](#inbound) line that named `viewer`.** Without one, `/file-view` is refused with an error `notice` and no event is sent
- **`window` only after one that named `viewer-window` too.** Without it, `/file-view --window` is refused with an error `notice` ("this harness can't open a new window") and no event is sent
- A `notice`, "Opened a viewer: docs/images/concepts.svg", follows it: the transcript's line, with or without `window`
- The `file-view` tool's answer says only what was done: "Asked FXMacroscope to show PATH beside your transcript, …" or "… in a new window (not on the phone); …"
- It is MICA's own: one arriving from a core is dropped
- There is no event that closes a viewer: only the human does, in the front end

### `open-file-editor`

```json
{"type":"open-file-editor","path":"docs/notes.md"}
```

`/file-edit` (old name `/open-file-editor`), typed by the human or called by an agent as the `file-edit` tool: open this file in an editor, for the human. The macro harness reading the events starts the editor session; any other client skips the event. The wire is fx-microprotocol's [editor-protocol.md](../../fx-microprotocol/docs/editor-protocol.md) (from fx-microprotocol 1.90.0, MICA 1.90.0).

- `path`: as for [`open-file-viewer`](#open-file-viewer); MICA has also checked that the file is UTF-8 text (a byte-order mark allowed, no NUL byte) of at most 5 MB
- **Sent only after an inbound [`harness`](#inbound) line that named `editor`.** Without one, `/file-edit` is refused with an error `notice` and no event is sent
- A `notice`, "Opened an editor: docs/notes.md", follows it: the transcript's line
- It is MICA's own: one arriving from a core is dropped
- There is no event that closes an editor: only the human does, in the front end

### `view-input`

```json
{"type":"view-input","payload":{"type":"editor-refresh","tag":"f1"}}
{"type":"view-input","payload":{"type":"editor-edit","base_rev":7,"changes":[{"from":18,"to":23,"text":"everyone"}],"tag":"f2"}}
{"type":"view-input","payload":{"type":"editor-selection","rev":8,"selection":{"from":18,"to":26},"tag":"f3"}}
```

File mode only ([file mode](#file-mode)): a frame for the file's view, one of the editor tools at work. `payload` is an editor frame up (fx-microprotocol's `editor::Input`): `editor-refresh` for `editor-read`, `editor-edit` for `editor-edit`, `editor-selection` for `editor-select`. The harness takes the line out of MICA's stream, marks it the conversation's (`origin` `conversation`: MICA sets none), and writes it to the view process; the answers come back as [`view-event`](#inbound) lines.

- **`tag`**, MICA's own (`f1`, `f2`, ...), is put back on the answers to it; an `editor-edit`'s answer is the untagged `editor-changes` with origin `conversation` and its `base_rev`, an `editor-selection`'s the untagged `editor-selection` with origin `conversation`
- **Each waits at most 15 seconds:** no answer by then is the tool's error, so a view that never answers can never hang a turn; a ⌃C cuts the wait short

### `file-moved`

```json
{"type":"file-moved","from":"docs/notes.md","to":"docs/meeting-notes.md"}
```

File mode only: the session's own `file-rename` moved its file. MICA has written the conversation's `about` already and works on `to` from now on; the harness moves the index's entry and the view with it. `from` and `to` are relative to the microspace root. The same line comes in when the harness followed the file elsewhere ([Inbound](#inbound)).

### `shell-run`, `shell-wait`, `shell-interrupt`

- **Gone** (item 105914): MICA sends none of these lines, and no longer names `shell-sandboxed` or `shells-resumed` in its `hello`
- **The agent's shells** are held by its own toolbox, over the shell link ([Shells](#shells))
- **Without held shells,** `run-shell` spawns its own sandboxed shell per call, as before

### `start-agent`, `list-agents`

The tools of the same names (fx-microprotocol's `docs/agent-starting.md`), sent only under a harness whose `harness` line names `start-agent`, in a folder or a file session; the harness takes them out of the stream, as it does the shells' lines:

```json
{"type":"start-agent","req":"toolu_01S","microspace":"mitp","name":"Rev One","provider":"glm","model":"big","role":"review","task":"review the diff"}
{"type":"list-agents","req":"toolu_01T"}
```

- **`req`** is the tool call's id; the answer (`agent-started`, `start-refused` or `agents`) repeats it, and one for no waiting call is dropped
- **`microspace`** is omitted for the caller's own
- **Waiting:** three and a half minutes (210 s, over maha's 195 s hold) for a start and half a minute for a list; ^C or a timeout stops only the wait, and the result tells the model to check `list-agents`, not to start again. No `tool-output` comes for these calls
- **The first message** is the harness's to send, as a `line` with the origin `agent`
- Without the feature neither is sent: each tool answers that it needs FXMacroscope


### `stop-after-turn`, `carry-on`

The tools `stop-agent-after-turn` and `carry-on-agent` (fx-microprotocol 7.1.0's `docs/agent-stop.md`), sent only under a harness whose `harness` line names `start-agent` (maha names `agent-stop` beside it):

```json
{"type":"stop-after-turn","req":"toolu_01U","agent":"miha/rev"}
{"type":"carry-on","req":"toolu_01V","agent":"miha/rev"}
```

- **`req`** is the tool call's id; the harness answers with `stop-answer` (`ok`, and a `detail` when it refused)
- **Who may:** the harness decides (the user, any agent of the macrospace, or the agent itself may stop one; only the stopper lifts it); MICA only asks
- **Waiting:** half a minute; a timeout tells the model to check `list-agents`, and ^C is the plain interruption
- Without the feature neither is sent: each tool answers that it needs FXMacroscope

### `agent-command`

The tool `send-command` ([agent-command.md](agent-command.md); fx-microprotocol 8.17.0's `docs/agent-command.md`), sent only under a harness whose `harness` line names `agent-command`:

```json
{"type":"agent-command","req":"toolu_01W","agents":["miha/rev","maha/engineer"],"command":{"kind":"provider","name":"anthropic-sonnet"}}
```

- **`req`** is the tool call's id; the harness answers with `agent-command-result`, one result per agent named
- **`command`:** `kind` is `provider`, `model` or `tier`; `name` is one word, or `default`
- **The outcomes:** `sent` (held for the agent's next prompt), `not-active`, `not-here` (another FXMacroscope holds it), `too-old` (its MICA doesn't name `agent-command-target`), `refused` (with a `detail`)
- **Who may:** the harness decides; MICA only asks, after the user's y/N
- **Waiting:** a minute; a timeout tells the model to check the agents in FXMacroscope, and ^C is the plain interruption
- Without the feature it is never sent: the tool is not listed, and a typed `/send-command` says it needs FXMacroscope
- **The target's side:** the line arrives as a `line` with `origin` `harness` and `by` (the asker's `CODE/STAMP`); see [Inbound](#inbound)

### `set-pacing`

The tool of the same name (fx-microprotocol's `docs/pacing.md`), sent only under a harness that offers `pacing` (the `harness` line's features); the harness takes it out of the stream, as it does the shells' lines:

```json
{"type":"pacing-set","req":"toolu_01U","policy":"economy"}
{"type":"pacing-set","req":"toolu_01V","override":"maximum","for":"1h"}
{"type":"pacing-set","req":"toolu_01W","back":true}
```

- **One change per line:** exactly one of `policy`, `override` (with `for`: `30m`, `1h` or `reset`, the default) or `back`; the wire's own check refuses any other form, and MICA checks it before the user is asked
- **the user's y/N first:** every call goes through MICA's ordinary tool approval; a decline is answered in the tool and nothing is sent
- **Refused while away:** MICA sends nothing while the agent is `away`; the harness checks `away` again for itself. `away` is only as fresh as the last prompt, so a turn that mail starts runs with that value
- **A `5` is a plain yes:** this call's gate opens no five-minute pass, so approving a pacing change never opens unsandboxed calls
- **The answer:** `pacing-answer` with the same `req`, `ok` true or false with a `detail` when refused; one for no waiting call is dropped
- **Waiting:** half a minute; ^C or a timeout stops only the wait, and a timeout's result says to take the pacing as unchanged (a change needs the user's yes, and only the answer says it was made), and to check FXMacroscope before asking again
- Without the feature the tool is not listed and answers that it needs FXMacroscope

### `reminder-set`, `reminder-cancel` and `reminders-changed`

The tools `reminder-set` and `reminder-cancel` are run by the toolbox, in the agent's package (`reminders.json`); no request for them goes on the wire. Only this goes out, under a harness that offers `reminders`:

```json
{"type":"reminders-changed"}
```

- **Offered** only to an agent with a package, under a harness that offers `reminders`; elsewhere neither tool is listed, and a call says what it needs
- **No y/N:** a reminder only ever prompts the agent that set it
- **Sent after** a set, or a cancel with an `id`, that the toolbox did; never after an `error:` answer or a bare list
- **A due reminder** arrives as a `line` with a `reminder` id
- **Marked ran:** at the start of the turn that line begins, the harness runs `fx-microtoolbox reminders ran --package P --id X`, then sends `reminders-changed`, whether or not the ran worked (a failure is a warning notice)
- **Held lines keep it:** a line held by a usage limit or the cold-resume gate is marked ran at the turn it starts when released
- **No turn:** a line that starts no turn (a command, or a held line the human replaced) is marked ran at once
- **The old scheduled prompts** (`prompt-schedule`, `prompt-cancel` and their answers) are no longer sent; an answer that arrives is ignored
- **A reminder with a `call`:** `reminder-set` takes `call` and `timeout` when the harness offers `reminder-calls` and the toolbox lists it
  - **The macro harness's tick:** it runs `fx-microharness reminder-run --package P --id X`, which prints one `ReminderRun` JSON (`exit`, `stdout`, `stderr`, `timed_out`, `bytes_cut`, `needs_session`) and exits 0
  - **`needs_session`:** a gate would have asked, so nothing ran and nothing was marked; the harness sends the reminder's `line` as before, and the session runs the call itself, before any model turn
  - **In the session:** `reminders ran` as the call starts, `reminders exit --id X --code N` when it ends; a quiet run (exit 0, no output) starts no turn, any other starts one with the call's result

### `conversation-deleted`

```json
{"type":"conversation-deleted","conversation":"2026-11-11-101500+1100-scratch"}
```

`/agent-delete` deleted the current conversation, typed by the human or queued by an agent through its `agent-delete` tool, and the harness ends the session for it. The wire is fx-microprotocol's [conversation-deleted.md](../../fx-microprotocol/docs/conversation-deleted.md) (from fx-microprotocol 1.76.0, MICA v1.74.0).

- `conversation`: the deleted conversation's directory name under `$(microspace-config)/agents/` (its stamp, and its slug if it had a name)
- **Sent only after an inbound [`harness`](#inbound) line that named `conversation-deleted`.** Without one, deleting the current conversation starts a fresh one and the session carries on, as it always has (`conversation-changed` and the rest of a switch)
- **It is MICA's last line:** MICA exits with code 0 straight after it, with no "Bye"
- Deleting a conversation that is not the current one sends nothing and ends nothing
- It is MICA's own: one arriving from a core is dropped

### `agent-renamed`

```json
{"type":"agent-renamed","req":"r1","ok":true,"conversation":"2026-11-22-125933+0800-scratch"}
{"type":"agent-renamed","req":"r2","ok":true,"pending":true}
{"type":"agent-renamed","req":"r3","ok":false,"detail":"the name \"scratch\" is taken by another conversation"}
```

The answer to an inbound [`rename-agent`](#inbound); the wire is fx-microprotocol's `docs/rename-agent.md`.

- `req`: the request's own
- `ok`: false means nothing was renamed
- `pending`: true (written only when true) means MICA is mid-turn and holds the rename for its next prompt; the rename itself is then seen by the later `conversation-changed`, and a failure when it is applied is a transcript notice only
- `conversation`: the new directory name, slug included; left out while `pending` and on a refusal
- `detail`: the refusal's text, left out otherwise
- It is MICA's own: one arriving from a core is dropped

### `restart-requested`

```json
{"type":"restart-requested","reason":"new release"}
{"type":"restart-requested","reason":"reinstalled","mid_turn":true}
```

`/restart [reason]`, typed by the human or queued by an agent through the `agent-restart` tool, under a harness that relaunches the session. The wire is fx-microprotocol's restart-requested.md.

- `reason`: the free text the one who asked gave; absent when none
- `mid_turn`: `true` when the `/restart` came from inside a turn (the model's own tool call, run as the turn ends): the agent was working, so the harness sends it a `line` with `origin` `harness` to carry on, and MICA's `[restart: ...]` note says so. Left out when false (a restart typed at the prompt). Without a harness that relaunches, MICA starts that turn itself after the exec, with the line `Carry on with what you were doing.` and `origin` `harness`; once, and a second `/restart` within a minute is refused, so a restart loop ends
- **Sent only after an inbound [`harness`](#inbound) line that named `restart-requested`.** Without one, MICA re-executes itself on the same conversation instead, and this line is never sent
- **It is MICA's last line:** the conversation is saved and its lock released first; MICA exits with code 0 straight after it, with no "Bye"
- It is MICA's own: one arriving from a core is dropped
- **What a client sees when MICA re-executes instead:** the same process id and the same pipes, with no `restart-requested` and no hang-up. The startup lines come again, mid-stream (the hello, the `[session: ...]` line, the "Resumed" notice and replay of the same conversation), then a notice saying MICA restarted, with the reason. A client keeps its connection and treats the hello as a new session's start
- **The client's `harness` and `editors` lines are carried across the exec** (on the new process's command line, in its `--restart-from` handoff), and restored as if they had arrived, so the new process has the same viewers, editors and features without a second `harness` line. Do not rely on that to change them: a line the client sends later still replaces them
- **The client sends nothing from the moment it submits `/restart` until the new hello arrives.** Lines MICA had already read from stdin but not handled are lost in the exec; bytes still in the pipe are kept

### `switch-requested`

```json
{"type":"switch-requested","agent":"2026-12-03-140112+0800"}
```

`/agent X` or `/agent-new`, typed or queued by an agent, under a container that starts a new MICA on the agent. The wire is fx-microprotocol's switch-requested.

- `agent`: the stamp of the agent to open (an old agent with no stamp: its name); for `/agent-new`, the package MICA has just made
- **Sent only under a container that offers it:** an inbound [`harness`](#inbound) line naming `switch-requested`, or `MICA_SWITCH_REQUESTED` set (not empty, not `0`) at the launch
  - MICA reads the variable and clears it at the start, so no tool inherits it
  - The variable is not a harness line: audit and the limited state behave as with no harness
- **The checks come first:** a target that is not there, is the current agent, or is held by another live session is refused as before, and the session stays
- **It is MICA's last line:** the conversation is saved and its lock released first; MICA exits with code 0 straight after it, with no "Bye"
- **A switch from a tool call** waits for the turn to end, as `restart-requested` does; nothing queued after it runs
- **Without such a container,** MICA re-executes itself on the target instead, and this line is never sent
  - The client sees what a restart's re-exec shows: the same process and pipes, and the startup lines again, for the other agent
  - Unlike a restart, there is no "restarted" notice and no carry-on turn
  - A launch's `--file` or `--view` is not carried: the target opens beside its own file, or none
- It is MICA's own: one arriving from a core is dropped

### `mcp-token-wanted`, `mcp-login`, `mcp-logout`

```json
{"type":"mcp-token-wanted","server":"linear","url":"https://mcp.linear.app/mcp","oauth":{},"reason":"startup"}
{"type":"mcp-login","server":"linear"}
```

OAuth for MCP servers (since mitp 8.10.0; fx-microprotocol's `docs/mcp-client.md`, "OAuth"; behaviour: [mcp-design.md](mcp-design.md#oauth-sign-in)).

- **`mcp-token-wanted`:** MICA asks for a server's token: `reason` `startup`, `unauthorized` or `insufficient_scope`, with the challenged `scope` for the last; the harness answers with an inbound [`mcp-token`](#inbound)
- **`mcp-login`, `mcp-logout`:** the user typed `/mcp-login NAME` or `/mcp-logout NAME`; sent only under a harness
- **Never a token:** none of these lines carries one

### `conversation-divider`

```json
{"type":"conversation-divider","id":"tabs","fresh":false}
```

- **No longer sent:** one agent runs per process, so a switch hands the agent to a new MICA ([`switch-requested`](#switch-requested), or a re-exec with no container) and never switches in place
- **An older MICA** sent it after a mid-session switch, before the switch's replay (`history-begin` reason `switch`)
- `id`: the conversation switched to, by its display name
- `fresh`: optional; `true` when the conversation is new (no entries)
- A client may still draw it as a divider naming `id`

### `provider-changed`

```json
{"type":"provider-changed","name":"anthropic-opus","usage_limits":false,"tier":"large","display_name":"Anthropic API","model":"claude-opus-5-5"}
```

`tier` is the tier the binding's model came from, when it did (the agent's tier pin, or the config's `[inference] tier`): `large`, `medium`, `small`, or any name the config defines; omitted when the model was picked by name (a model pin, `--model`, `[inference] model`, a shorthand). It goes with every `provider-changed`, so a front end shows the tier an agent runs on after a default-provider move or a `/tier`.

`usage_limits` says whether the provider reports account usage figures: `true` for a subscription (the claude core's providers), `false` for an API key, so a front end words its placeholder "none from this provider" rather than "no figures yet" (fx-microprotocol's `docs/usage-limits.md`). It goes with every `provider-changed`.

`account` (since v6.17.0) is the Claude account the agent runs on, by its name in the record (`docs/claude-accounts.md`): shown beside the provider. It is sent only on the Claude subscription, when the active account's name is valid and is not a lone `default` (`default` is sent when more than one account is recorded); otherwise it is left out, never null. After an account switch, the new name goes with the next turn's `provider-changed`.

`display_name` (mitp v7.17.0) is the provider's name a person reads, shown in place of the label:

- the config's `display-name` on the provider's table (a shorthand's own, else its provider's): the shipped `fireworks` says "Fireworks", `z-ai` "Z.ai"
- else from the protocol: `claude-code` "Claude Code", `anthropic-messages` "Anthropic API", `openai-chat-completions` at `api.openai.com` "OpenAI API"
- else left out, and the front end falls back to its own guess from `name`

`model` (mitp v7.17.0) is the model's whole id as sent to the endpoint: the models table's `id`, else the name as given (`accounts/fireworks/models/glm-5p3`); a front end shows its last `/` segment. Left out when unknown.

The inference provider in use: sent at startup, before the first `conversation-changed`, and again whenever it changes (`/provider`, or a conversation whose pin names another). The name is the binding's *label*, a display string: the shorthand's name when one names the provider-and-model pair (`claude-code-opus`), else `provider/model` (`anthropic/opus`); a front end never parses it. On the claude core it is the claude-code binding's label, e.g. `claude-code-opus` (sent when a conversation moves onto it, and when a session starts or switches onto one). The `prompt` request repeats it.

### `approval-declined`

```json
{"type":"approval-declined","command":"run-shell-unsandboxed: brew upgrade"}
```

The terminal UI's alone: a front end that owns the human's terminal on the core's host --- the launcher's child, whose approvals reach the human over the wire. A client with no terminal of its own never sees this line: its approvals still cross as `approve` requests (a GUI answers them itself); only a session run with stdin a pipe and no client declines without asking.

### `usage`

```json
{"type":"usage","input":1234,"cache_read":40,"cache_created":12,"cached":56,"output":789,"reasoning":101,"latency_ms":2468,"ttft_ms":412}
```

One request/response pair's token cost, sent when the model's reply completes. The fields are the usage-log row's, normalized: `input` and `output` are prompt and completion tokens; `cache_read` and `cache_created` are the anthropic-style cache hit and miss counts; `cached` is the openai-style cached-prompt count (a subset of `input`); `reasoning` is the reasoning tokens inside `output`. `latency_ms` is the whole request's wall time, `ttft_ms` the time to first token --- both real measurements, rounded. Fields the provider does not report are omitted; the event itself is omitted when the provider reported no tokens at all (a failed request). A front end composes its display from what is present.

### `usage-limits`

```json
{"type":"usage-limits","source":"claude-subscription","observed_at":1794390000,"status":"allowed","resets_at":1794402600,"limiting_window":"five_hour","windows":[{"name":"five_hour","utilization":0.24,"resets_at":1794402600,"status":"allowed"}],"overage":{"status":"allowed","in_use":false}}
```

The account's usage limits, as the core saw them (the claude core: Claude's subscription windows), forwarded as they came; the fields are in fx-microprotocol's `docs/usage-limits.md`. MICA draws nothing for it.

- **A last-value event:** MICA keeps the newest of each `source` (by `observed_at`; an older one is dropped, not forwarded) and sends the kept ones again after the replay answering an inbound `replay`, for a watcher that attaches late
- **Account-wide:** the kept figures outlive a conversation switch and a core restart; a new session starts with none until its core sees them
- **Not recorded:** state, never part of the conversation record
- **Saved for the account:** each figure MICA keeps also goes to `$(user-state)/usage-limits.json` (`~/.local/state/fx-agents/`), one entry per `source`, the event as `UsageLimits` serialises it (the active Claude account's; another account's are in `usage-limits-NAME.json`, and `UsageLimits.account` names the account a figure is for: fx-microprotocol's `docs/claude-accounts.md`). Every MICA on the account writes it, under one lock (`usage-limits.lock`): a write reads the file, keeps whichever figures are newer by `observed_at`, and replaces it atomically (a temporary file, then a rename); a failed write warns once a session and stops nothing. `fx-microharness --usage` reports it (`--usage --json` prints it as it is), for agents that pace their work by it

### `usage-spend`

```json
{"type":"usage-spend","source":"claude-subscription","fetched_at":1794390000,"enabled":true,"used":{"amount_minor":541,"currency":"USD","exponent":2},"capped":true,"limit":{"amount_minor":2000,"currency":"USD","exponent":2}}
```

The account's extra usage (fx-microprotocol 6.9.0): whether it is on, the spend this month, the cap and the prepaid balance, as a core's login fetched them; the fields are in fx-microprotocol's `docs/usage-limits.md`. MICA draws nothing for it.

- **A last-value event:** like `usage-limits`, but newest by `fetched_at` for each `source`; an older one is dropped, not forwarded, and the kept ones go out again after the replay answering an inbound `replay`
- **Not recorded, not saved:** state, never part of the conversation record; the account's file in `$(user-state)` (`usage-spend.json` for `default`, `usage-spend-NAME.json` for another account) is the claude core's login's, and `fx-microharness --usage` prints the active account's line after the windows and each other account's with its age

### `context-status`

```json
{"type":"context-status","percent":41,"cache_expires_at":"2026-11-13T13:20:00Z"}
```

The context-fill percentage and the prompt cache's expiry, sent mid-turn so a front end's figures don't wait for the next `prompt` (the fields are in fx-microprotocol's `docs/context-status.md`).

- **When:** each time the core reports a new `status` mid-turn, to every front end of the conversation
- **Same figures as the `prompt`:** `percent` is the one the `prompt` gate would show, `cache_expires_at` the one it computes (`prompt`, above); the field is omitted when none is known
- **`tokens` and `max_tokens`:** after each API usage, `tokens` is the input size of the last request (omitted until the first usage; after a compaction or a clear the size is 0 and the estimate below stands in) and `max_tokens` the recommended maximum, `[agent.context] context-max-tokens` (default 100000; omitted when 0). The `prompt` frame carries both too. The first time `tokens` goes above `max_tokens` the log has one `context-over-max` line; it fires again after the size drops back
- **`estimate: true`** (175628): before the first real figure, `percent` and `tokens` are miha's estimate of what the first request holds, not 0
  - it is the sum of the system prompt, the instruction pieces and the tools, scaled by `ESTIMATE_RATIO` (1.29), plus the core's own additions (`overhead_tokens`), over the core's `compacts_at`
  - a resumed conversation sends the `input` of its `cache.json`; after a compaction, the core's `post_tokens`, else the sum and the summary
  - the `prompt` frame carries it too while it stands; it is omitted when false
  - the first real `usage`, or a core `status` above 0%, ends it, and one `context-estimate` log line gives `estimate`, `real` and `source`
  - display only: the over-maximum line, idle compaction and the cold-resume gate read real figures
- **Not at a turn's end:** the `prompt` frame that follows still carries both, and no `context-status` is sent for it
- **Not replayed:** state of the moment, never part of the conversation record, and not sent again to a late watcher
- **A core that reports `status` only when a turn ends** (today the micro core, fx-microloop) gives no mid-turn updates: the figures then arrive in the `prompt` alone

## Gate requests

While a gate request is unanswered, the core is blocked. Answer it with exactly one reply of the matching type.

### `prompt`

```json
{"type":"prompt","percent":12,"provider":"anthropic-opus","conversation":"ui-split","cache_expires_at":"2026-11-13T13:20:00Z"}
```

The core waits for the human's next submission.

- `percent`: how full the model's context is, 0 to 100. It changes mid-turn too: see [`context-status`](#context-status).
- `tokens`, `max_tokens`: the last request's input size and the recommended maximum, as in [`context-status`](#context-status); each omitted when unknown.
- `provider`: the inference provider in use.
- `conversation`: the current agent's display name, as the terminal shows it (`new-agent`, a file agent's path), for a prompt or a title to show; this is not the short ID of `conversation-changed`, so a client finds the agent by that one.
- `cache_expires_at`: when the current conversation's prompt cache expires, RFC 3339 in UTC: its last API request plus the core's cache lifetime (idle compaction's timer and lifetime, below), already past once it has expired. `null` when no lifetime is known (a micro-core provider with none), or no request was made since the session began or the conversation was compacted. A front end counts down from it locally (fx-microprotocol's `docs/cache-countdown.md`).
- No `marker` (removed with mitp 1.99.0): a multi-line submission is one `line` whose text holds newlines: the terminal UI assembles a `>>` block itself, as its own line editing.

Replies:

- `line`: the submission. The text means what a typed line means: a message to the model; `/command ...`; `$command` or `$$command`; `quit` or `exit`; or empty, to resend the conversation as it stands after a failed turn or a `$$`. An optional `editor_context` (fx-microprotocol's `docs/editor-context.md`) says what the human's focused editor or viewer shows; MICA writes it into the message, before `[cwd: ...]`, as `[editor: $/path, lines 42–48 (42:5–48:20) selected:` and the selected text in `«»` (or `cursor at 120:1`, or `(text not included: 312 lines)` past the 4 KB cap), `[viewer: $/path]`, then `[also open: $/a, $/b]`. A `rev` in it (always there in a file session) follows the path: `[editor: $/docs/notes.md, rev 7, line 2 (2:1–2:13) selected:`. Every line replaces the last one's; a line without it is as it always was. A `$` or `$$` line runs in [file mode](#file-mode) as in a folder session. An optional `origin` (`mail`: the harness's own nudge about waiting mail; `harness`: a line the harness queued on its own account, such as the carry-on after a restart; fx-microprotocol's `docs/line-origin.md`) is recorded on the `user` entry the line files and on its `human-input` log record, and goes to the core on the `submit`, which shows the model such a line as the one `[harness: ...]` line of a `<turn-context>` block with no text of the human's (fx-microprotocol's `docs/turn-context.md`); a line without it was typed. Only a typed line, a sent command (`harness` with `by`, [agent-command.md](agent-command.md)) or the emergency line (`harness`, `/emergency-on` or `/emergency-off`) runs as a command (`/...`, `$...`, bare `quit` or `exit`); a line from any other origin (`schedule`, `agent`, `mail`, `harness` with no `by`, an unknown one) goes to the AI as text, after a warning notice that it was not run (164646). The `approve` and `reply` gates may carry an `ask` id that a harness stamps for its watchers; MICA never sets it.
- `quit`: end the session (exit 0). The core says `Bye` and releases the conversation's lock; the session's end stops the core, the toolbox and the network proxy.
- `interrupted` or `interrupt`: also ends the session, as ⌃C at the terminal prompt does.

**A prompt can be followed by another with no reply between.** When an idle conversation's prompt cache is about to expire, MICA compacts it ([functional-design.md](functional-design.md), idle compaction): the open prompt lapses, the compaction's events follow (the `[compacting while idle, before the prompt cache expires]` notice first), then a fresh `prompt` with the new `percent`. A reply sent meanwhile is not lost: it answers the fresh prompt. A client treats the latest `prompt` as the open one.

### `approve`

```json
{"type":"approve","command":"run-shell-unsandboxed: brew upgrade","detail":"{\"command\": \"brew upgrade\", \"timeout\": 600}","five_minutes":true}
```

A tool call needs the human's approval before it runs. `command` is the subject, one line. `detail` is the call's full arguments, for the front end to show on request; it may be empty, when there is nothing more to show.

Every approval carries `five_minutes` (mitp's `GateRequest::Approve`, 110858), so a client offers "Approve for 5 Minutes" from the gate's own word, not a copy of the rule:

- **`true`:** the plain gate; a `5` approves the call and opens the five-minute pass
- **`false`:** a `5` approves this call alone; a slash tool's or a macro command's own y/N and `set-pacing` (`gates::approve_no_pass`), every `chrome-…` gate, and the cold-resume gate
- **Absent:** an older MICA; the reader falls back to its own rules

The request also carries `call_id` when the call being gated has one: the model's id of the tool call, the same string as the `call_id` of its `tool_call` entry and its `tool-call` audit entry (mitp 5.19.0). A harness copies it onto the `approval` it logs for the answer, so a view joins an approval to its call exactly. It is left out (the key is absent, never null) when no call is being served or the core gave the call no id:

```json
{"type":"approve","command":"git-push: origin main","detail":"{}","call_id":"toolu_01b","five_minutes":true}
```

The prompt of a read-only `chrome-…` call that offers the read pass (below) also carries `read_pass_host`, which a client reads to show an `r` control:

```json
{"type":"approve","command":"chrome-read-unsandboxed: https://docs.rs/serde","detail":"{\"host\": \"docs.rs\"}","read_pass_host":"docs.rs","five_minutes":false}
{"type":"approve","command":"chrome-tabs-unsandboxed","detail":"{}","read_pass_host":"","five_minutes":false}
```

- **Absent:** `r` is not offered at this prompt (every other approval, and a `chrome-…` call the pass does not cover)
- **A host** (lowercased): `r` is offered and would cover exactly that host
- **Empty:** `r` is offered with no host to name; the `chrome-tabs` prompt, which has none (its pass covers later `chrome-tabs` calls only)
- **Opaque:** shown, never parsed (microprotocol's docs/read-pass-answer.md)

An approval can offer **choices** instead of yes and no (mitp 6.6.0, `microprotocol::limits`): the request carries `choices`, a list of `{id, label}`, and `default`, the id a plain `y` stands for. The cold-resume gate is the one that does ([functional-design.md](functional-design.md), cold resume): its `command` is `resume on a cold cache`, its `detail` says the size and why, and its choices are `send`, `compact`, `clear` and `cancel`, with `send` the default. Both keys are left out of every other approval:

```json
{"type":"approve","command":"resume on a cold cache","detail":"182k tokens to re-read uncached: the last request was 3 h 12 min ago, and the cache lasts 1 h","five_minutes":false,"choices":[{"id":"send","label":"Send"},{"id":"compact","label":"Compact first"},{"id":"clear","label":"Clear context"},{"id":"cancel","label":"Cancel"}],"default":"send"}
```

- **The answer is the chosen id:** `{"type":"decision","answer":"compact"}`, with the comment after a `:` as for any approval
- **A plain `y`** reads as the default; any other plain answer (`n`, `5`, `yes`, `show`, empty) declines, which is `cancel`; a hang-up cancels
- **No answer is given for the human:** the five-minute pass does not cover this gate, `5` here opens no pass, and no setting answers it for a line the human typed
- **A client that does not know `choices`** shows the plain y/N, where `y` sends and a decline cancels

Reply with `decision`:

- `y` approves. Case does not matter.
- `5` approves this call and opens a five-minute pass in which every unsandboxed call runs without asking, except a `chrome-…` call (each asks); at a gate whose `five_minutes` is `false` (a `chrome-…` prompt, a slash tool's or a macro command's own y/N, `set-pacing`) `5` approves that call alone and opens no pass.
- `r` at the prompt of a read-only `chrome-…` call (`chrome-read`, `chrome-screenshot`, `chrome-tabs`, a `scroll` of `chrome-act`) that names a usable host approves it and opens the read pass: later read-only calls on exactly that host (no subdomains) run without asking until the agent's session ends, a new conversation starts or a `chrome-close` succeeds. The harness says so in a `notice` just above the prompt, and offers it on the wire as `read_pass_host`. An `r` answered to an approval that did not offer it declines, as any unknown answer does.
- Anything else declines.
- Text after the first `:` is a comment that goes to the model with the verdict: `n: use the sandboxed fetch instead`.
- Showing `detail` is the front end's job. A `show` answer declines.

`interrupted` (or `interrupt`) cuts the turn short.

### `reply`

```json
{"type":"reply","request":"Which branch should I base this on?"}
```

The model asked the human a question. Reply with `answer`; its `text` (multi-line, as typed) becomes the tool call's result. `interrupted` (or `interrupt`) cuts the turn short.

### `shell`

```json
{"type":"shell","command":"git log --oneline -3","shared":true,"cwd":"docs"}
```

A `$command` (or, `shared`, a `$$command`) line crosses as this gate: the front end that answers runs it, wherever the human's shell is (the terminal UI's launcher in the foreground with the terminal's stdin, so interactive programs work; Macroscope in zsh locally, or over ssh for a remote session). The core never runs an escape itself.

It runs in the conversation's working directory, `cwd`: the same one the AI's tools use, in the form of [`cwd-changed`](#cwd-changed), relative to the microspace root. The line shares it: a `cd` there moves the AI's directory too.

Reply with `shell`: the `command`, its `output` as the front end showed it (stdout and stderr interleaved; it may be empty for a plain `$`, which files nothing) and its exit `code` (128 plus the signal number for a signal death, 130 for ⌃C). The core logs it and, for `$$`, files the transcript into the conversation (a `shell` entry: the command, its output without ANSI codes, and the exit code) and sends the "added to the conversation" `notice`; the transcript goes with the next submission, and an empty submission (bare Enter) sends it alone. A bare `$` or `$$` arrives with an empty `command`: the front end shows the usage, and answers with code 0.

The reply also says where the line's shell finished: `cwd`, in the same form, when that is inside the microspace; or `cwd_outside`, the absolute `pwd -P`, when it is not. A new `cwd` becomes the conversation's working directory, and `cwd-changed` follows. A `cwd_outside` is refused: the directory stays where it was, and a warning `notice` says so, `[cd refused: /tmp is outside the microspace --- the working directory stays $/docs/]`. With neither (not known), nothing changes. The AI isn't told separately: it sees the directory on its next turn line.

Answered `eof`, the front end can't run `$` lines: **nothing runs**, and the core sends a warning `notice`, `[this front end can't run $ lines --- nothing ran]`; a `$$` files nothing. With an empty command, `eof` gets the usage `notice` instead.


## Inbound

| Line                                                          | Answers           | Meaning                                                                                                                                                                                                                                                                               |
| ------------------------------------------------------------- | ----------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `{"type":"line","text":"..."}`                                | `prompt`          | the human's submission, optionally with `editor_context`; a `harness` line with `by` (a `CODE/STAMP`, mitp 8.17.0) is a sent command: it passes a usage limit's hold, a notice names the sender, it runs as typed, starts no turn and wakes no agent, and a fresh `prompt` follows it |
| `{"type":"agent-command-result","req":"...","results":[...]}` | none              | the answer to an `agent-command`, to the tool call waiting for it: each agent's `outcome` and `detail`                                                                                                                                                                                |
| `{"type":"pause"}`                                            | `prompt`          | go away (asleep), as a blank Enter past the threshold does (`title` `away`, the prompt again; not for an agent that stays awake); nothing is resent or filed. Only to a MICA whose `hello` names `pause`                                                                              |
| `{"type":"unpause"}`                                          | `prompt`          | come back from `away`: `title` `idle` and the prompt again; nothing is filed, resent or started, and when MICA is not away the same two lines and nothing else. Only to a MICA whose `hello` names `unpause`                                                                          |
| `{"type":"quit"}`                                             | `prompt`          | end the session                                                                                                                                                                                                                                                                       |
| `{"type":"decision","answer":"y"}`                            | `approve`         | the approval answer, as typed                                                                                                                                                                                                                                                         |
| `{"type":"answer","text":"..."}`                              | `reply`           | the answer to the model's question                                                                                                                                                                                                                                                    |
| `{"type":"shell","command":"...","output":"...","code":0}`    | `shell`           | the escape the front end ran (`cwd` / `cwd_outside`: where it finished)                                                                                                                                                                                                               |
| `{"type":"eof"}`                                              | `shell`           | "I can't run it": nothing runs, a notice says so                                                                                                                                                                                                                                      |
| `{"type":"interrupted"}`                                      | any gate          | ⌃C at that gate                                                                                                                                                                                                                                                                       |
| `{"type":"interrupt"}`                                        | any gate, or none | ⌃C: at a gate, as `interrupted`; otherwise, cut short what runs                                                                                                                                                                                                                       |
| `{"type":"replay","tag":"..."}`                               | none              | replay the current conversation (`history-begin` reason `request`)                                                                                                                                                                                                                    |
| `{"type":"replay-more","before":15,"count":4,...}`            | none              | the entries before `seq` 15 (`history-begin` reason `more`)                                                                                                                                                                                                                           |
| `{"type":"harness","features":["viewer"],"version":"..."}`    | none              | a macro harness spawned this MICA, and what it does with its events                                                                                                                                                                                                                   |
| `{"type":"editors","paths":["docs/notes.md"]}`                | none              | the files of MICA's microspace now open in the harness's editors                                                                                                                                                                                                                      |
| `{"type":"view-event","payload":{...}}`                       | none              | file mode: a frame from the file's view                                                                                                                                                                                                                                               |
| `{"type":"file-moved","from":"...","to":"..."}`               | none              | file mode: the harness followed the file to `to`                                                                                                                                                                                                                                      |
| `{"type":"shell-result","call":"...",...}`                    | none              | ignored (item 105914): the harness's own shells are gone                                                                                                                                                                                                                              |
| `{"type":"shell-refused","call":"...","reason":"busy"}`       | none              | ignored (item 105914): the harness's own shells are gone                                                                                                                                                                                                                              |
| `{"type":"agent-started","req":"...","address":"..."}`        | none              | agent starting: the answer to a `start-agent`                                                                                                                                                                                                                                         |
| `{"type":"start-refused","req":"...","reason":"name-taken"}`  | none              | agent starting: the harness started nothing for that `start-agent`                                                                                                                                                                                                                    |
| `{"type":"agents","req":"...","agents":[...]}`                | none              | agent starting: the answer to a `list-agents`                                                                                                                                                                                                                                         |
| `{"type":"stop-answer","req":"...","ok":true}`                | none              | agent states (mitp 7.1.0): the answer to a `stop-after-turn` or `carry-on`, to the tool call waiting for it                                                                                                                                                                           |
| `{"type":"rename-agent","req":"r1","name":"scratch"}`         | none              | rename this agent (only to a MICA whose `hello` names `rename-agent`); answered at once by `agent-renamed`                                                                                                                                                                            |
| `{"type":"place","place":{...}}`                              | none              | where the human is, from the harness (only to a MICA whose `hello` names `place`); `"place":null` withdraws it, with `why` `stale`, `off` or `other`; never answered                                                                                                                  |
| `{"type":"harness-event","text":"..."}`                       | none              | a note for the agent from the harness (mitp 8.10.0; only to a MICA whose `hello` names `harness-event`); never answered                                                                                                                                                               |
| `{"type":"stop-pending","by":"...","at":"...","active":true}` | none              | a stop is pending (only to a MICA whose `hello` names `stop-pending`); `active` false withdraws it; never answered                                                                                                                                                                    |
| `{"type":"mcp-token","server":"...",...}`                     | none              | OAuth (mitp 8.10.0): a server's header (`authorization`, or `null`) and its `state`, the answer to `mcp-token-wanted`, or sent unasked when it changes                                                                                                                                |
| `{"type":"shells-resumed","shells":[...]}`                    | none              | ignored (item 105914): the toolbox reports the shells it brought back                                                                                                                                                                                                                 |

**`interrupt` while no gate is up** cuts short the running turn (`notice` `[interrupted]`, then the next `prompt`); a running escape is the front end's own to interrupt. The interrupt lands when the core next reaches a gate: it never cancels the next submission.

**The replay requests** answer no gate: they are answered at once, at any time, mid-turn included, with a replay.

- `replay`: the current segment under the same caps as a session start, for a watcher that attaches late or reconnects. It holds every entry filed so far, the running turn's included.
- `replay-more`: `before` is a `seq`; `count` is optional (absent or 0: `replay-entries`); `conversation` (optional) is the stamp of the conversation the client is scrolling: when it is no longer current, the request is skipped with a note on stderr, since the switch's replay has superseded it.
- `tag` (optional, on both) is the client's own, echoed in `history-begin`.

**The `place` request** answers no gate and gets no answer; the wire is fx-microprotocol's `docs/place.md`.

- **Held in memory only:** the place replaces the one held (a place that is not valid is ignored); it is never written to stderr, a log or a file of its own (the context line is kept in the conversation's JSON, as the history is), and a line that does not parse is skipped without its text
- **In the context:** the next turn's `[place: ...]` line, above `[now: ...]`, at the level `[agent] place` allows: a new line on the first message of a conversation, after a compaction or a retraction, when the place moved over 100 m or changed locality or time zone, and once when it is withdrawn; at `off` nothing reaches the conversation
- **A restart** carries the place (or a withdrawal) over a pipe the exec inherits, never in the environment, and on no disk

**The `stop-pending` line** answers no gate and gets no answer (fx-microprotocol's `docs/agent-stop.md`, "Reaching a running agent").

- **A call not yet started is refused** with "not run: stopped by X at T; make no more calls, say you were stopped"; a running call finishes, and its result carries a stop note
- **The second refusal in a turn** makes MICA send `interrupt`, once no call is in flight
- **It is not the ^C flag,** so calls running side by side are not cut
- **A withdrawal** (`active` false) clears the flag

**The `harness-event` line** answers no gate and gets no answer (fx-microprotocol's `docs/harness-event.md`).

- **The note reaches the model once,** as `[harness: TEXT]`: on the next tool result when a turn runs, else first in the next turn's context
- **A newer note of the same kind replaces a kept one:** the kind is its first two words
- **Logged by size only**

**The `mcp-token` line** answers no gate and gets no answer. MICA passes the header on to the toolbox, keeps no copy, and logs it by size only.

**The `rename-agent` request** answers no gate and is answered at once by [`agent-renamed`](#agent-renamed), at any time.

- **At the prompt** the rename is applied before the answer: the conversation's directory gets `-{slug}` appended to its stamp (the slug of `name`), the typed name is kept in its `meta.json`, `conversation-changed` follows with the new `id` and the same `stamp`, a `[renamed to NAME]` note is filed, and the answer carries the new directory name
- **Mid-turn** the rename is held, so the record and the core's files never move under a running turn: the answer is `ok` and `pending` at once, and the rename is applied as the prompt loop comes round. A second request while one is held replaces it
- **Refused now,** whichever the state: a file agent (named by its file), a `name` with no slug, a slug another conversation has
- **A replaced request gets no second answer:** the first request's `req` was answered `ok` and `pending`; a later request while it is held supersedes it, and the client goes by the later `conversation-changed`
- **After it, the tools' `$MICA_AGENT` is the new directory name:** the core and the toolbox are restarted for the new name before the next turn; `MICA_AGENT_TMP` is under the stamp and does not change. The restart ends the agent's Chrome session (it belongs to the directory name), so any Chrome read pass is dropped, and the next Chrome call opens a session again

**The `harness` line** answers no gate and gets no answer. The macro harness that spawned MICA writes it first, before it answers any gate.

- `features`: what the harness does with MICA's events. `viewer`: it starts a viewer session for each [`open-file-viewer`](#open-file-viewer). `viewer-window`: it acts on that event's `window`, telling its apps to show the viewer in a new window. `editor`: it starts an editor session for each [`open-file-editor`](#open-file-editor), and sends the `editors` line. `conversation-deleted`: it ends the session when MICA sends [`conversation-deleted`](#conversation-deleted), so MICA exits instead of carrying on in a fresh conversation. `restart-requested`: it relaunches the session when MICA sends [`restart-requested`](#restart-requested). `switch-requested`: it starts a new MICA on the agent [`switch-requested`](#switch-requested) names. `workers` and `worker-approval` are ignored: MICA sends no `worker` events
- `version` (optional): the harness's own, for diagnostics; MICA writes both to its session log
- `fenced_links` (optional, since mitp 8.10.0): the path-only links the harness fences; MICA follows such a link only when the toolbox lists the features and this list names it, and passes it per call in `--links`. A later `harness` line replaces the list. A MICA with no harness follows none, and writes a record of what it fences under `$(user-state)/macroharness/fenced/`
- **The line at launch:** FXMacroscope hands its `harness` line over at every launch, not only a restart, in the `--restart-from` handoff ([`restart-requested`](#restart-requested)). MICA reads that line's `fenced_links` before it loads the config, so the start follows the links it names. A MICA counts as having no harness only when its launch carried no line and none has come since
- MICA keeps the line for the session. Without it, or without `viewer` (or `editor`) in it, `/file-view` (or `/file-edit`) is refused: a plain terminal or a direct connection has nowhere to show a file
- It is a line and not an environment variable so that it reaches only the process the harness spawned, not the tools that process runs

**The `editors` line** answers no gate and gets no answer. A harness offering `editor` sends it after its `harness` line, and again whenever the set changes ([editor-protocol.md](../../fx-microprotocol/docs/editor-protocol.md)).

- `paths`: every file of MICA's microspace open in an editor, relative to the root, sorted; empty when none is (a missing `paths` reads as empty). Each line replaces the last
- An `edit-file` or `write-file` result (either form) on one of these files ends with a note: `note: this file is open in the human's editor; their edits save within a second, so read it again before editing it further`. The write still goes ahead. A result on any other file carries no note
- A new session has no editors open until the harness says otherwise

### File mode

`fx-microharness --file PATH --view editor|viewer CONVERSATION` (`-` for a file with no conversation yet) runs MICA as a folder session with one file in front, beside its view, under a macro harness (fx-microprotocol's [file-sessions.md](../../fx-microprotocol/docs/file-sessions.md)). Its own lines, both ways:

- **Out:** [`view-input`](#view-input), the editor tools' frames; [`file-moved`](#file-moved), after its own `file-rename` of the file
- **`view-event` in:** every frame the view's watchers get (changes, saves, states, selections), and the answers to MICA's own, its `tag` put back. MICA keeps the text in step with them, so an edit is against the text the view holds. A `diagnostic` payload (`{"type":"diagnostic","text":...,"tag":...}`: the harness or the view refused MICA's frame) ends the waiting tool at once, as its error. A read's answer ends at `editor-refreshed` (`{"type":"editor-refreshed","rev":...,"tag":...}`, after the state, the content and any selection). A frame for nobody waiting is only learnt from
- **`file-moved` in:** the harness followed the file (a rename from outside, a relink): MICA works on `to`, writes `about`, and tells its serving toolbox (`{"type":"file_moved",...}`)
- Outside file mode both are ignored, and nothing sends them

### Shells

- **The agent's shells are held by its own toolbox** (`agent-shells`, fx-microprotocol's `docs/agent-shells.md`): `run-shell`, `shell-wait` and `shell-interrupt` are `exec`s over the shell link ([tools-design.md](tools-design.md), the folder agent's shells)
- **The harness's own shells are gone** (item 105914): no `shell-run` lines go out, and `shell-result`, `shell-refused` and `shells-resumed` lines in are ignored
- **The shells resumed:** after a relaunch, the toolbox names the shells it started again, each `{label, command}`
  - **The note:** the next turn's context has `[shells resumed: now-wave (while true; do sleep 300; done)]`, after `[place: ...]` and before `[now: ...]` (mitp's `resume::shells_resumed_note`)
  - **Once:** the note is taken by that turn; several lines before it make one note
  - **Held in memory, for the session's next turn:** a switch before it carries the note to the new agent, since the shells run on in the session under it
  - **Asking for it:** `run-shell`'s `resume`
- **`$` and `$$` lines** keep their route, the [`shell`](#shell) gate, which such a harness answers itself in the human's chosen shell; MICA changes nothing for them

**A reply sent while no gate is up** waits for the next gate, and answers it whatever it is. A reply of the wrong type for its gate reads as end-of-input at `approve` (it declines) and at `reply` (it cuts the turn short); at `prompt`, an `answer` counts as a `line` and a `decision` ends the session. So send a reply only in answer to its request.

**Closing stdin** ends the session promptly, mid-turn too: every gate reads end-of-input from then on (an approval declines), the running turn is cut short as by `interrupt`, the conversation is saved as an interrupt leaves it, and the process exits 0. An answer that crossed before the close is not lost: it is still queued for the next gate, and gets its turn; the hang-up cuts only what was already running when it landed, never the drained answer's turn.


## The fixtures

Two files, one object per line, each with one owner:

```json
{"case": "catalog", "dir": "out", "wire": {"type": "thinking-dot"}}
```

- `case` is `catalog` (at least one line of every type and inbound verb, by hand) or `session` (the recorded session, in order).
- `dir` is `out` (core to client) or `in` (client to core).
- `wire` is the line itself.

The catalog is the protocol's, fx-microprotocol's [docs/protocol-catalog.jsonl](../../fx-microprotocol/docs/protocol-catalog.jsonl): its `crates/microprotocol/tests/protocol_fixtures.rs` decodes and re-encodes every line, and fails if the catalog misses a type.

The recorded session is this repo's, [protocol-session.jsonl](protocol-session.jsonl), the harness's own behaviour: `crates/microharness/tests/jsonl_mode.rs` re-records it against the real binary and fails on any drift; `UPDATE_GOLDEN=1` (the `regen-goldens` script) re-records it, and the recording is normalised: the version is the fixed `0.0.0-fixture` (so a release does not change it, only a protocol change does), temp paths become `/Users/alice/src/demo`, the conversation ID, its stamp and the context percentage are fixed values.

fx-microprotocol's [docs/fixtures/](../../fx-microprotocol/docs/fixtures/) holds the conversation record's example files, for clients (fx-macroscope's `MicaProtocol`) to decode against:

- The segment files are exactly as on disk.
- The event streams have one `{"dir":"out"|"in","wire":{...}}` object per line, as in the catalog and the recorded session but without `case`; `protocol_fixtures.rs` round-trips them too.
- The replay streams' `history` lines are the compacted segment's entries, under the caps, so the files agree: fx-microprotocol's `crates/microprotocol/tests/conversation_record.rs` (against its own copy of `fixtures/`) loads both segments, checks the context rule and the compaction copies against them, and replays the segment into each stream's `history` lines.

| File                                                                                                  | What it is                                                                                                                                |
| ----------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------- |
| [segment-short.jsonl](../../fx-microprotocol/docs/fixtures/segment-short.jsonl)                       | a first segment: a session, tool calls and results, a `$$` run, an approval, a retract                                                    |
| [segment-after-compaction.jsonl](../../fx-microprotocol/docs/fixtures/segment-after-compaction.jsonl) | the segment the short one's compaction opened: the summary, the kept copies, then more, ending with a `tool_result` over the field cap    |
| [replay-stream.jsonl](../../fx-microprotocol/docs/fixtures/replay-stream.jsonl)                       | a session start over the compacted segment, up to the first `prompt`, with the default caps: every entry sent, the long `tool_result` cut |
| [replay-stream-capped.jsonl](../../fx-microprotocol/docs/fixtures/replay-stream-capped.jsonl)         | the same start with `replay-entries` 4: the tail moves back to the `assistant` entry, 5 sent, `history-done` reports 14 omitted           |
| [divider.jsonl](../../fx-microprotocol/docs/fixtures/divider.jsonl)                                   | an older MICA's mid-session switches: the command, `conversation-changed`, `cwd-changed`, `conversation-divider`, then the replay         |
| [requests.jsonl](../../fx-microprotocol/docs/fixtures/requests.jsonl)                                 | `replay-more`, `replay` and live `entry` events, in a session capped at 4 entries                                                         |
