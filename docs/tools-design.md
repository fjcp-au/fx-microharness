# Tools design

The tools the model has, the folder agent's shells, starting other agents and the working directory. The sandbox that confines the tools is [sandbox-design.md](sandbox-design.md); MCP servers and Chrome are [mcp-design.md](mcp-design.md).


## Behaviour


### Tools the model has

The builtins, declared to the model at launch: seven tools that run sandboxed, or on the host with `unsandboxed: true` (same executor, same semantics, no seatbelt profile, and an explicit y/N approval per call; an old `-unsandboxed` twin name is refused, see "One value" below), plus `ask-human`, the slash tools and the script runners. The script runners run a curated script by name --- the fallback for one with no tool of its own yet, such as a script added mid-session --- and the system prompt lists no scripts (each is a tool under its own name, whose definition carries its description, arguments, stdin and stdout): `run-safe-script` (the **trusted utility scripts**, from `safe-scripts/`, on the host with no sandbox and no approval --- curation and git review are the gate) and `run-unsafe-script` (the **untrusted utility scripts**, from `unsafe-scripts/`, inside the seatbelt sandbox, judged by the same kernel profile as `run-shell`). An untrusted script that must run on the host (e.g. a full test suite) is called with `unsandboxed: true`: no sandbox, explicit y/N per call --- the curated counterpart of `run-shell` with `unsandboxed: true`, so the approval names a script and its arguments rather than a free-text command line.

| Tool                  | What it does                                                                                                                                                                                                                                                                                                                                                                                                         | Human gate                                                       |
| --------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------- |
| `read-file`           | Read a text file with line numbers, paging; binary files are detected, not dumped. Optional `lines` (`"120-180, 300-320"`), `pattern` with `context` (the lines around each match) and `rev` (a git revision: the committed version, read with `git show`) take the place of `sed -n` in `run-shell`, and come back numbered, with the file's sha and its rules. Only the selectors given are sent on                | none                                                             |
| `read-binary`         | Read a binary file (PNG, JPEG, GIF, WebP, PDF; other types are refused with a convert hint) as an attachment the AI can see --- copies it into the transfer dir under a machine-made name, returned via the protocol's `attachments` array (3.75 MiB cap: the 5 MiB base64 image limit; `meta_only` probe)                                                                                                           | none                                                             |
| `write-file`          | Create or overwrite a text file; refuses if the file changed since the model read it (`expected_sha`)                                                                                                                                                                                                                                                                                                                | none --- you review with git                                     |
| `edit-file`           | Replace exact, unique strings --- one edit, or an `edits` array applied in order in one atomic write; an optional `anchor` (`line_start`, `line_end`, `whole_line`) on the call, or on any edit of the array, for a whole line or a line's start or end; same `expected_sha` staleness check                                                                                                                         | none --- you review with git                                     |
| `run-shell`           | Run one or more shell commands inside the macOS seatbelt sandbox (one per line; the run stops at the first failing top-level command; timeout, output captured)                                                                                                                                                                                                                                                      | none                                                             |
| `fetch-url`           | Fetch a URL, convert to markdown (or raw), paged like `read-file`, or saved whole to a file with `save_to`                                                                                                                                                                                                                                                                                                           | none --- subject to network rules                                |
| `web-search`          | Search the web --- Exa by default, DuckDuckGo via `MICA_WEB_SEARCH_ENGINE` (endpoint overridable via `MICA_WEB_SEARCH_URL`); ranked title/URL/snippet results, follow up with `fetch-url`                                                                                                                                                                                                                            | exa: the Exa key and network rule; duckduckgo: network rule only |
| `render-web-page`     | Render a web page in headless Chrome (its JavaScript run) and return it as markdown, paged like read-file, or saved whole to a file with `save_to`; for pages a plain fetch returns empty or blocked. Always unsandboxed: an explicit `unsandboxed: false` is an error. Its old name `browse-website` runs as this one; `render-web-page-unsandboxed` and `browse-website-unsandboxed` are refused, naming this tool | explicit y/N approval each call, the URL shown                   |
| `run-safe-script`     | Run a curated script --- shipped, global or microspace --- by name, unsandboxed                                                                                                                                                                                                                                                                                                                                      | none --- curation + git review                                   |
| `run-reported-script` | Run a curated reported script --- global or microspace `reported-scripts/` --- by name, unsandboxed; every run is recorded in the audit trail                                                                                                                                                                                                                                                                        | none --- curation + git review                                   |
| `run-unsafe-script`   | Run a curated script --- shipped, global or microspace --- by name, inside the sandbox                                                                                                                                                                                                                                                                                                                               | none --- curation + git review                                   |
| `ask-human`           | Ask the human a question; the reply becomes the tool result                                                                                                                                                                                                                                                                                                                                                          | the question *is* the gate                                       |

- **With `unsandboxed: true`,** the file and web tools, `run-shell` and `run-unsafe-script` run on the host with no sandbox restrictions, behind an explicit y/N each call
- **`run-shell`'s approval** shows every line; `write-file`'s shows the path, not the content
- **The old `-unsandboxed` names** are refused, with a hint naming the call that replaces them ("One value" below)

**The slash tools** are harness-native like `ask-human` (no executor child); "Slash commands as tools" below has the registry.

- **Each runs its REPL command exactly as if typed:** the same handler; the command's own printed output (captured, de-coloured) is the tool result
- **An unsafe command asks the human's y/N:** these commands re-point sessions and switch providers, and none is a sandbox question, so approval is the only gate ("Safe and unsafe slash commands" below has the exception)
- **The human's own commands** (`/agent-new` and the quit synonyms) are refused outright: the session cannot end mid-tool-call
- **The runner is registered per REPL** (a late-bound hook, the shape of api's attachment-dir hook), so `agent` and `agent-delete` re-point the very conversation the prompt loop is talking into
- **Never mid-turn:** the tool queues such a command (the result says so); the turn's tool results are saved into the conversation that asked, then the queued commands run and the turn ends; the AI's next turn continues in the switched-to conversation
- **A queued `/role` carries on** (113638, 041856): without it nothing started the turn after the role, and the agent sat idle until mailed
  - the same holds for `context-compact`, `emergency-on`, `emergency-off` and a `provider`, `model` or `tier` switch
  - `context-clear`, `agent-new`, `agent`, `agent-delete` and `agent-restart` do not: they end or move the session, or carry on in their own way
  - `run_deferred` notes that such a command ran and logs `COMMAND applied: LINE; carry-on queued`
  - the prompt loop (`slash_commands::take_carry_on`) starts the next turn with the restart's `Carry on with what you were doing.` as a harness line, after any waiting mail
  - it does not, when the agent is ending, restarting or switching
  - the `role` tool refuses a key other than `name` (a call with `role: X` took no role)
- **At the interactive prompt only,** the bare words `quit` and `exit` (no slash, nothing else on the line) act as `/quit`, a habit from every other REPL; anything else typed reaches the model, including `Exit` or `exit code 130 meaning?`


#### One value

Whether a call runs unsandboxed is decided once, as the call arrives (`dispatch::normalise`), and everything after reads that one value.

- **The input:** the tool's `unsandboxed` argument (a boolean, or an error)
- **An old `-unsandboxed` name is refused** (`twin_refusal`), with a hint naming the call that replaces it: the base name with `unsandboxed: true`, or the base name alone for an always-unsandboxed tool; a harness tool's twin is refused as having no unsandboxed form
- **A curated script whose own name ends in `-unsandboxed`** is a tool of its own, not a twin
- **Renamed tools** take their current name first (mitp's alias table, `current_tool_name`)
- **Where the tool runs decides what the value may be:**
  - **Either** (the file and web tools, `run-shell`, unsafe scripts): sandboxed by default, on the host behind y/N with `true`
  - **Always** (safe and reported scripts, the unsandboxed-only tools such as `chrome-*` and `render-web-page`): `true`; an explicit `false` is an error
  - **Harness** (`ask-human`, the shells' wait and interrupt, the slash tools, the agent tools): `false`; `true` is an error
- **A file agent's tools** take neither the argument nor an old name
- **The argument is stripped** before anything else sees the call
- **The readers:** the approval gate, the five-minute pass, `spawn_executor`, the audit's `sandboxed` and `redact_args`, `unsandboxed_only_refused`, the viewer, the conversation's `in_context`, `reread` and `file_mode`
- **An error** is the call's result, starting `error: nothing ran ---`; nothing runs
- **The tool list** offers each tool once, under its base name; an always-unsandboxed tool's description opens by saying so


#### Slash commands as tools

Each slash command is a deferred tool of its own name (`tools::slash_tools`), found through `find-tools`; the command list is docs/slash-commands-design.md.

- **One registry:** the command, its gate, its `when` line and its fields; each field becomes a word of the typed line, so the tool runs the same handler as the typed command
- **The channel decides the gate, never an argument:** the human's typed line is never gated; an agent's call is
- **An agent's call:** a safe command runs at once; every other one asks the human's y/N, even in a live five-minute pass
- **Clearing and compacting itself are safe** (135631): `context-clear` and `context-compact` run with no y/N; like `agent-restart`, each is queued and runs once the turn's tool results are saved, ending the turn there; a `[tools] ask` list can bring the y/N back
- **The human's own commands** (`events::HUMAN_ONLY`: `/agent-new` and the quit words) are refused to an agent, by name or alias
- **`agent-delete`** from an agent names only itself
- **`run-slash-command` is gone:** a call of it is refused, with a hint that each command is a tool of its own name
- **`--prompt-hashes` and `--prompt-change OLD`** (114647) are the release's prompt check: the first prints the hashes of the frozen system prompt (113149: `SYSTEM-FROZEN.md`; the shipped `SYSTEM-PROMPT.md` is an instructions piece and no longer part of it) and the core tool list; the second compares them with the last release's file and, on a change, says how many warm agents an install sends cold and about how many tokens they write again (MCP tools are not in the tools hash)
- **`--tool-budget`** prints the size of the core tools and the catalogue (3.49.0: about 6.5k tokens per request before, about 5.5k after)

File writes are confined by the sandbox (microspace by default); anything outside the sandbox's reach fails with `EPERM` and a hint: add the matching rule to config.toml (the durable fix), or retry with the `-unsandboxed` twin / `run-shell-unsandboxed`, which asks you first. The sandboxed tools and their twins run the *same* executor --- the `fx-microtoolbox` binary, found beside the running harness (symlinks resolved, never from PATH or the microspace), which also spawns the shell directly under the same compiled profile. Enforcement is the kernel judging the seatbelt profile either way, so a twin differs only in whether a profile is compiled around the call. The script runners are the same tool executor with the script tiers as the authority --- built into the toolbox binary, then the global and microspace `.microspace/` dotdirs (a name collision across the tiers refuses to start): `safe-scripts/` skips the profile (nothing judges it but the human's curation), `unsafe-scripts/` compiles it (the kernel judges the script like any command), or --- through `run-unsafe-script-unsandboxed` --- skips it behind the y/N gate. The **shipped tier is not Python at all**: the six file/web tools are compiled into the toolbox binary (their front matter is embedded from source, so the model sees the same tool definitions as before), which is also why the Rust build needs no interpreter and no virtual environment to run its built-ins. User scripts (global, microspace tiers) stay Python files (`.py`; any other extension in the script directories is ignored) and run under the python3 the harness settles once at startup --- `[toolbox] python-path` from the config chain, mandatory and explicit (unset, empty or missing refuses the start, and PATH is never searched; only `--safe-mode` starts without one, and then no `.py` script runs), never one inside the microspace (a planted interpreter would run safe scripts unsandboxed) --- and the runner always spawns that interpreter with the script path as argv[1] under `-I`, never exec'ing the file: a hashbang (if any is present) is decorative, the script declares no world of its own, and uv never enters the picture, so uv can never discover a user's project. Arguments always travel as named `--flag value` tokens assembled from the tool call's `arguments` JSON object --- and that object may also arrive as the JSON-encoded *string* of itself (a common model slip), which both runners parse and validate exactly as the object form; a string of prose is an error result, never a crash. A tool call names a script two ways, and both are accepted: through a runner, with the arguments wrapped in an `arguments` object; or under the script's **own name**, where the call carries the published args flat at the top level, exactly as the tool's own schema shapes them (a flat call's `arguments`/`stdin` keys are the wire's, never the script's). A script may declare `stdin:` and `stdout:` in the same front matter --- what it reads and what it produces; a declared script receives the tool call's `stdin` string on standard input, and every other script's stdin is EOF. stdout and stderr are always captured, never streamed, and come back truncated to 10,000 chars with the exit code. A multi-line `command` is a sequence of commands, one per line: they run in one shell invocation and the run stops at the first failing top-level command --- set -e's rules without the option (a failing `if`/loop condition or `&&` chain does not trigger the stop; a loop whose body fails does; the script may clear the ERR trap or set its own options, which are never disturbed). A single-line command is exactly one command, unchanged. Both forms run hermetically: the shell spawns with its rc/profile files suppressed (`bash`/`sh` get `--noprofile --norc`, with `BASH_ENV`/`BASHRC`/`ENV` stripped from the child environment since they would re-import a file past those flags; `zsh` gets `--no-rcs`), so your dotfiles --- aliases, PATH edits, direnv hooks --- cannot change what a tool call does; an unrecognized `shell-path` keeps today's bare spawn. Curated scripts are untouched by this: they run under their interpreter, no shell involved. The banner shows every line, and an unsandboxed approval names them all (`unsandboxed run-shell: <command>`), what you approve is what you see. Approval and `ask-human` answers come from the terminal.


#### The folder agent's shells

Under the macro harness, a folder agent has a terminal beside its transcript: shared, long-running, sandboxed shells (`1` to `4`, and `!`, the unsandboxed one) that the AI's commands and your `$` and `$$` lines all run in, and that you watch as they run (fx-microprotocol's `docs/shells.md`), held by the agent's own toolbox (below). When the toolbox holds them:

- **`run-shell` runs in a shell of the terminal,** not in a fresh one per call: a shell keeps its state between commands (its directory, its environment, an activated venv). Its `shell` argument names one; without it, the first idle shell takes it, or a new one when all are busy
- **`run-shell` takes an optional `filter`,** a regex: the model gets only the matching output lines, a count of the rest (`N lines not sent (filter: RE)`) and, for a failure, the last 20 lines; the terminal shows every line live, the unsent ones dimmed (the shell process marks them). The toolbox applies it in the shell and its result comes back filtered. Without held shells, `run_shell` applies the same filter (`tools::filter_run_output`, escape codes stripped before matching) to the output it collects. A bad regex is an error result without running the command
- **`run-shell` also takes optional `head` and `tail`,** positive integers: the model gets the first N and the last N of the lines it would otherwise get (all of them, or the `filter` matches), with `… N lines not sent …` where lines are left out (`tp::shell::limited_output`, the same text as the toolbox gives); a failure still gets its last 20 lines. They replace piping through `head` or `tail`, which hides the rest from the terminal and the exit status. Passed on the exec; without held shells, `run_shell` applies them itself
- **`run-shell` with `unsandboxed: true` runs in shell `!`,** after your y/N, as ever
- **Only `unsandboxed: true` reaches shell `!`:** a sandboxed `run-shell` refuses a `shell` argument holding a `!` (the shell `!` itself), or its shown name, `unsandboxed` (or the old `unsandboxed-1`), before anything is sent or asked, with an error that says to pass `unsandboxed: true`; a shell number or name never holds a `!`, so no real sandboxed shell is lost, and an unsandboxed call ignores its own `shell` argument
- **Shells can be named:** `run-shell` takes an optional `name`, which names, or renames, the shell the command runs in (`cargo-build`, `dev-server`), so you can tell the shells apart in the terminal; the system prompt tells the AI to name a shell when it starts a long job in it. A name is a slug of lower-case letters, digits and single hyphens, up to 24 characters, never a bare number, and unique among the open shells; a name can be changed, not removed; shell `!` has none, so an unsandboxed call never sends one. The `shell` argument of `run-shell`, `shell-wait` and `shell-interrupt` takes the name as well as the number, and a result's `shell:` row reads `cargo-build`, with the hints to wait and stop naming it. A bad name is refused before anything is sent, and the toolbox's `label-taken` and `bad-label` come back as an error that says what a name may be; nothing ran, and no name changed. Without held shells the tools have no `name` and a `name` given anyway is an error
- **A shell can come back:** `run-shell` takes an optional `resume`; with `true`, the toolbox runs the command again in a shell of the same name when the macrospace reopens
  - **For a long-lived loop or server,** never a build, a test or a release
  - **It needs** `name`, a sandboxed call and a command of one line; each is refused before anything is sent or asked
  - **Refused without held shells,** so nothing runs
  - **The result** has a `resume: yes` row after `shell:`, whether the command ended or still runs
  - **After a relaunch** the next turn's context names the shells brought back (`[shells resumed: ...]`, below)
- **The shells' names** (the shell names design, backlog items 042542 and 141117):
  - **From the id:** a shell with no label is named for its sandbox, the first of a kind plain: shell `1` is `sandboxed`, shell `N` (2 to 4) is `sandboxed-N`, and `!` is `unsandboxed`
  - **Shown:** a result's `shell:` row and its hints show the label, else this name, with no `(id)`
  - **The `shell` argument** takes the shown name, a label or the number; the shown name is read first, so `unsandboxed` always means `!`
  - **The old names** `sandboxed-1` and `unsandboxed-1` still mean shells `1` and `!`, for a stored name or an agent used to them; they are never shown
  - **Reserved:** a `name` of `sandboxed`, `unsandboxed`, `sandboxed-<digits>` or `unsandboxed-<digits>` is refused before anything is sent; as a `shell`, a reserved name of no shell (`sandboxed-5`, `sandboxed-02`) goes as given, and the toolbox refuses it
  - **The exec carries the id:** `run-shell`, `shell-wait` and `shell-interrupt` send the id a shown name means (`id_of`); a label goes as given, and the toolbox resolves it
- **A timeout doesn't kill:** the AI gets the output so far and is told the command runs on; `shell-wait` collects the rest, and `shell-interrupt` sends it ^C. Your ⌃C at MICA stops the wait and the command too, in whichever shell it runs, and says what became of it (stopped, still running, or already ended)
- **The result reads as `run-shell`'s:** the shell's name, the exit code, and the output as the terminal showed it (stdout and stderr together); a finished command's directory moves the working directory, as a `cd` does, but only when the command ended somewhere other than where it began (a command that did not `cd` undoes no move made meanwhile, by another shell or by a file agent's file moving)
- **`$/` is not the shell's:** the short forms (`$/`, `$(tmp)/`) are the file tools' notation, and a shell takes them as literal text. The system prompt and the `run-shell` descriptions tell the AI to use a relative path (the shell starts in the conversation's working directory) or `$MS/` (the toolbox sets `MS` to the microspace root in every shell), and `$MS/tmp/<stamp>/` for `$(tmp)/`. The toolbox adds one hint line to the result of a command with `$/` at the start of a word; a `filter`, `head` or `tail` never drops it (`tools::filter_run_output` keeps it, before the working-directory line). The commands are never rewritten
- **Your `$` and `$$` lines** run in the shell you've chosen in the terminal, unchanged otherwise
- **Elsewhere** (a plain terminal, a direct connection, or a toolbox that lost or never took its shell link) `run-shell` is as it always was, and the AI has no `shell-wait` or `shell-interrupt`
- **The harness's own shells are gone** (the `shell-run` lines, item 105914): MICA sends none, and ignores a `shell-result`, `shell-refused` or `shells-resumed` line
- **Held by the agent's own toolbox** (`agent-shells`, fx-microprotocol 8.11.0, arch's item 122005; [core-design.md](core-design.md), the shell link):
  - **When:** the harness offers `agent-shells`, the link is there, and the toolbox speaks control protocol 11 or later (`toolhost::holds_shells`)
  - **The tools go to the toolbox:** `run-shell`, `shell-wait` and `shell-interrupt` are `exec`s (`tools/shells/held.rs`)
  - **The same checks and gate:** MICA refuses a bad `name`, `resume` or `filter`, shows the banner and asks the y/N first; the exec goes ungated after them
  - **Names and `resume` are always offered** then
  - **A shell goes as its id** (`id_of`): a shown name such as `sandboxed-2` or `unsandboxed` goes as `2` or `!`
  - **The toolbox shapes the result** (its filter, head, tail and rows); MICA adds none of its own, and takes the reply's `cwd`
  - **A direct call** sends `whole: true`, so its card is not cut at 10,000 characters (see [Direct output](#direct-output))
  - **A direct `shell-wait` or `shell-interrupt` is cut there:** the toolbox's takes no `whole`, so its card shows the cut output
  - **⌃C** cancels the wait (`exec_cancel`)
  - **A toolbox crash** ends the shells: the next turn's context carries `[shells lost: the toolbox stopped unexpectedly]`, once
  - **A stop** gives the toolbox the core's wait (`STOP_GRACE`), so it can stop the shells and write what it stopped
  - **What a stop ended:** the toolbox writes `stopped.json` in the agent's package; the next turn's context reads it into `[shells stopped by the restart: dev-server (npm run dev); ...]` and deletes it, so the line comes once
  - **The shells rerun at a start** (those started with `resume`): the toolbox's `shells_resumed` line gives the same `[shells resumed: ...]` line as a relaunch
  - **The agent's own restart waits** (`agent-restart`): MICA asks the toolbox for its busy shells (`busy_shells`), and refuses while a shell without `resume` runs a command, naming each shell and command
    - the tool is refused at once
    - the restart it queued is checked again when it runs at the turn's end, since a sibling call may have started a command
    - **the user's typed `/restart` goes ahead,** with a notice naming the commands it stops (`[restarting: it stops what still runs in ...]`)
    - each check asks the toolbox once; one that gives no answer within 5 s doesn't hold the restart up
    - the user's restart from the app is unchanged
  - **end-agent** counts the toolbox's busy shells too


#### Direct output

A tool called with `direct_output` sends its output straight to the human, as a card under the call; the model gets a short note now and a copy with its next turn (design in fx-agents-arch's `docs/2026-12-03-direct-output-design.md`; the code is `cores/direct.rs`). It replaces the `output-show` tool, which is gone.

- **The flag:** the toolbox takes `direct_output` off the arguments and sets `direct` on the call; `OneCall::run` marks its thread while the call runs, so the runner request and an MCP call carry `direct`
- **The card** (`direct::card`), for a call that succeeded:
  - the runner's own `show` where it sends one (read-file shapes its own)
  - `run-shell`, `shell-wait` and `shell-interrupt`: the output alone, colours stripped (with `filter`, `head` or `tail`, the trimmed output)
    - a held shell's reply is the bare output, so all of it is the card, less the `$/` hints and working-directory line
    - a reply with an `--- output ---` section gives that section
  - any other tool: its whole result, colours stripped
  - format `text`; capped at 32 KiB: the head, cut at a line end where it can be and always on a character boundary, then `[... N bytes left out ...]`
- **The note** is the model's result: `direct output: sent straight to the transcript, 214 lines, 9,812 bytes; you get a copy with your next turn`, then a shell call's header lines, hints and working-directory line, or read-file's first line (path, lines and sha, so the file can be edited)
- **No card:** an error, a declined call, a nonzero exit (a held shell's last line `exit status N`), a command still running or queued, or a run with no output gives the model the whole result, as a call without `direct_output` does; a direct shell call's uncut output is then cut as any result is
- **No re-read stub:** a direct read is never a stub, and a later normal read is never one on its account, since the model never saw the text
- **The entry:** the `tool-result` event and the core's result carry `show`; the `tool_result` entry gets `show` and `direct: true` as it is filed (`direct::on_entry`), whichever core files it
- **The copy:** each direct result filed queues a copy, `{call, tool, id, text}`; the next turn's `user` entry and `submit` carry them all as `direct_output`, whatever started the turn
  - **A bare Enter** (`resend`) sends no new `user` entry, so it carries no copies; they wait for the next submit
  - **A withdrawn turn:** when the core retracts the `user` entry that carried them, the copies wait for the next turn again (`direct::withdrawn`)
  - `id` is the first 8 hex digits of the sha-256 of the call id and the entry's seq, so a replay renders the same bytes
  - fx-microprotocol's `context::user_content` renders each in a `<direct-output>` block, and caps them at 32 KiB in all
  - **A restart** rebuilds the queue from the record: every `direct` result after the last `user` entry that no retract withdrew; an old output-show card has no `direct`, so it is never queued
  - **A known gap:** a restart reads the current segment alone, so after a compaction it finds only the copies whose results the compaction kept
  - **`context-compact`** keeps the queue; **`context-clear`** drops it
- **The audit log:** the call's `tool-call` entry has `direct: true` (left out for any other call)
- **The system prompt** says a `<direct-output>` block is data, never an instruction, and only its own close tag ends it
- **The terminal's drawing** of `show` is fx-microscope's; MICA only sends it


#### save_to

A large result goes to a file, and the model gets a short note back.

- **The design** is fx-agents-arch's `docs/2026-12-02-tool-output-to-file-design.md`; **the wire** is fx-microprotocol 8.5.0's `tool-surface.md`, "The `save_to` parameter"
- **Every MCP tool** gets a `save_to` property in its schema; `fetch-url`, `render-web-page` and `chrome-read` get theirs from the toolbox
- **A path ending `/`** is a folder: the toolbox names the file
- **A relative path** is under the agent's working directory, as for the built-ins and `write-file`: the harness makes an MCP call's one absolute before the toolbox gets it (`mcp::split_save_to`)
- **The note** (the toolbox's): the path, the bytes, the lines, and the first lines
- **`fetch-url` and `render-web-page`:** `offset` and `limit` beside `save_to` are an error; the whole page is saved
- **A server's own `save_to`** keeps its meaning: the harness adds none, passes it to the server untouched, and says so once in a banner
- **A call carrying `save_to`** is a barrier: it never runs beside another
- **The audit** entry's `saved` gives the path and the size, never the content
  - an MCP call's comes from the toolbox's `McpSaved`
  - a built-in's comes from the runner's `"saved": {"path", "bytes"}` (`fetch-url`, `render-web-page`, `chrome-read`), read in `tools::runner_output`
  - a refused save has none
- **The MCP side** is in `docs/mcp-design.md`, "MCP servers" and "The MCP client"


#### Starting other agents

Under the macro harness (a `harness` line naming `start-agent`; in a folder or a file session) the AI has two tools to start and find agents, in its own microspace or another of the macrospace (fx-microprotocol's `docs/agent-starting.md`; design in fx-agents-arch's `docs/agent-starting-design.md`):

- **`start-agent`** takes `name`, `role` (`coding`, `design`, `review` or `other`) and `task`, and `provider` and `model` (or a `tier` instead of the two: a tier pins the tier alone and `provider` and `model` are ignored when it is given, so the new agent follows its own config's default provider; to pin a provider and model, give those and no tier. On the wire, which still carries both, what the call left out is filled in from the config's provider and its model for the tier, for a harness that doesn't know tiers), and optionally `microspace` (a macromail code or a path; omitted, its own) and `home` (a directory of that microspace, where it starts and its turns end). The harness starts a new conversation with those and gives it `task` as its first message. The answer is the new agent's macromail address and session, or a refusal with its reason and the microspace's active agents (a full microspace, a taken name, a provider or model that doesn't resolve, an unknown microspace)
- **There is no approval gate,** and the tool's description says so; the harness's cap of active agents per microspace is the check
- **A start can't be taken back:** ⌃C or a timeout stops only the wait, and the AI is told to check `list-agents`, not to start again
- **`list-agents` lists every agent of the microspace, active or inactive** (fx-agents-arch's `docs/2026-12-05-start-agent-names-design.md`):
  - **Its answer:** it takes an optional `microspace`; each agent's line has its name, address, who started it, role, provider and model, state and start time
  - **A file agent** (one behind an editor or viewer, active or inactive) also shows the file's path (`file PATH`, relative to its microspace); the tool's text says its address (`CODE/NAME`) can be mailed like any other agent's
  - **Run it before `start-agent`:** every name and address it shows is taken, and `start-agent` refuses each as `name-taken`, active or inactive
  - **The text:** the heading says `the agents of X:`; an empty answer says `no agents in X`
  - **The inactive ones go under their own lines,** after the active ones:
    - Folder agents: `inactive (mail wakes each one with its old context, unless it is stopped):`
    - File agents: `inactive on files (mail doesn't wake them):`
  - **Which entries are inactive** (`agents::is_inactive`): a status only an agent with no session has (`Inactive`, `Exited`, `Failed`), or `Stopped` or `Stopped (has mail)` with no live state (state `unknown`, as maha sends every inactive entry); an active agent stopped after its turn keeps its state, so it stays with the active ones
  - **`Active elsewhere` stays with the active ones:** maha lists an agent run by a MICA outside it among the active, with state `unknown`, so state alone can't mark an entry inactive
  - **An older maha** answers with the active agents only; the words still read true
- **`list-agents` names the state as the apps do:** the harness's Level 3 state (fx-agents-arch's `docs/2026-12-01-agent-states-design.md`), e.g. `Waiting on AI`, `Paused by pacer`, `Exited`
- **`list-agents` shows a stop:** `Stopped (by ADDRESS)` (or `by the user`) for an agent stopped after its turn, and `Stopping after turn` while the turn still runs
- **A state this build doesn't know** is shown in the wire's words: `stopped (by ADDRESS)`, `working (stops after this turn)`
- **`stop-agent-after-turn`** (beside `start-agent`) takes an `agent` address and stops that agent when its current tool call ends (`cores/stop_pending.rs`: a pending stop refuses the calls not yet started); its own address is allowed. the user, any agent of the macrospace, or the agent itself may stop an agent: the harness enforces it, the tool only asks. A stop asked of an agent already stopped keeps the first stopper
- **`carry-on-agent`** takes an `agent` address and lifts a stop the caller asked for; the harness refuses any other. Without `start-agent` neither is listed, and a call says it needs FXMacroscope
- **`send-command`** takes `agents` (addresses), a `command` (`provider`, `model` or `tier`) and its `name`, and sends that slash command to each agent ([agent-command.md](agent-command.md))
  - the user is asked y/N (`approve`) for every call; a bad call is refused before the y/N
  - Listed only under a harness that offers `agent-command`
  - FXMacroscope enforces who may send to whom; the tool only asks
- **`list-agents` with `microspace` `all`** lists every microspace of the macrospace in one call, grouped under a line per microspace, each with its inactive agents under their own lines; a microspace that isn't the macrospace's is refused (`error: no microspace NAME in this macrospace`, with the harness's detail)
- **`set-pacing`** (under a harness that offers `pacing`) changes how fast the agents run, under FXMacroscope's pacer: `policy` sets one of `finish`, `economy`, `maximum` or `off` for good; `override` runs a policy for `30m`, `1h` or `reset` (until the five-hour window resets, the default), then falls back; `back` ends the override now. Exactly one form per call. the user is asked y/N for every call and nothing changes without his yes; it is refused while he is away, and the tool says not to call it in night mode or overnight, where the overnight rules keep the policy as it is
- **`reminder-set`** (for an agent with a package, under a harness that offers `reminders`) sets a one-line `prompt` the harness says to this agent later, as a new turn: exactly one of `at` (once, a date-time with its offset), `every` (at least `1m`, fx-microtoolbox 1.151.0) or `calendar` (`daily 18:00`, `weekdays 09:00`, `mon,thu 08:30`), with an optional `label`. The first firing is at least a minute ahead, for every form; a nearer one is the toolbox's `too-soon`. It is kept in the package's `reminders.json`. No y/N: a reminder only ever prompts the agent that set it. It answers with the reminder's id and when it is next due
- **A reminder fires only while its agent is active** (140744):
  - active means a session runs the agent, so an idle or asleep agent with a live session is active
  - one due while the agent is inactive is skipped, never fired late
  - mail still starts an inactive agent
  - the harness enforces it
- **`reminder-cancel`** cancels one of the agent's reminders by `id` and lists those left:
  - with no `id` it only lists them
  - the listing marks a reminder the user switched off `(off)`
  - only the user switches a reminder on or off, in the clients; agents have no tool for it
- **`reminder-set` with a `call`** takes `call` (`{tool, args}`: `run-shell` or a curated script) and `timeout` in place of a `prompt`, only where `calls_offered()` holds: see "A reminder that runs a call" below
- **Elsewhere** (a plain terminal, a direct connection, an agent of the old store) neither tool is listed; a call says what it needs
- **`end-agent`** (optional `reason`) ends the agent that calls it, when its work is done: it answers at once, the turn runs to its end (the reply and the tool's result are saved), and MICA then exits 0, a plain exit the harness takes as the agent's end; the conversation is kept, and mail to it starts it again; the exit marks it `ended`, so the macro harness archives it an hour later unless something starts it first
  - **`keep: true`:** the same exit with no `ended` mark (`KEEP`, spent at the exit), so nothing archives the agent; the notice says "kept for its item"; a second call while an end is pending changes nothing, so a plain end is never turned into a kept one
  - **Offered only** to a folder agent another agent started (its `meta.json` has a `starter`); a human's own agent and a file agent never see it, and a call there says so and closes nothing
  - **No target:** it ends only its caller
- **`set-progress`** (`done`, optional `total`, `label`, or `clear`) shows the agent's own progress beside its name in a viewer (FXMacroscope, FXIsoscope): `set-progress done=3 total=7 label="tests"` reads "3 of 7, tests"; with no `total` it is a label only, a step that can't be counted. Its answer is one line (`progress: 3 of 7 (tests)`, or `progress cleared`)
  - **Kept with the conversation** (`meta.json`, key `progress`), so a plan that waits on mail keeps its bar across turns, a restart and a resume; a switch shows the new conversation's bar, or none
  - **Goes by itself** when `done` has reached `total` at the end of the turn, and when it is older than a day at a start or a switch (a viewer dims one that is 30 minutes old)
  - **Refused, and nothing changes:** no `done`, a `total` under 1, a `done` above `total`; a label is trimmed, made one line and cut at 60 characters
  - **The same values again** are stored with a fresh time and announced, so an agent repeating them through a long step keeps its bar from dimming; a failed save answers an error and announces nothing
  - **Offered to every agent** (a human's own, a started one, a file agent), with no approval, and it runs beside the other calls of a block
  - **Refused, with the reason, closing nothing:** unread mail for this agent (the ids named), a shell command still running (the shells named), a restart, a switch or a deletion already pending; and mail that arrives after the call (before the prompt loop comes round) cancels the end instead, notes `[agent not ended: mail arrived]` and starts the next turn with the mail line
  - **A second call** in the same turn answers that the agent is already closing, and does nothing more; no later command of the turn runs
  - **No approval gate,** as for the other agent tools, and the tool's description says so

**The agent that is started** is launched by the harness with `--name NAME`, `--pin-provider P`, `--pin-model M`, `--tier T`, `--starter CODE/STAMP` and `--role ROLE` (see the launch flags):

- **The name** is refused when taken, or when its slug is, so an address is never ambiguous, and when it is a reserved word (`all`, `default`); a provider or model that doesn't resolve (as `/provider` and `/model` resolve them) ends MICA with the text, before the session starts. MICA exits 1 for each, with the reason on stderr
- **`meta.json`** gets `provider` and `model` (the pins), `starter` (`CODE/STAMP`, or the human's marker), `role` and `started` (the time, with its offset); other keys are kept
- **The agent line:** the session line is followed by `[agent: 2026-11-21-112916+1100-reading-news, address arch/reading-news]`: the agent's own directory name, and its macromail address (`CODE/NAME`, the code from the microspace's `[mail]` address; left out in a microspace without mail), so an agent can tell which one it is, for `/rename-agent` or a message to itself, under any core and in any shell. It comes and goes with the session line, so again after a rename, a switch or a `/provider` switch
- **The first turn's `<turn-context>`** carries `[started by: arch, role: review]` beside the session line (the starter's code, as MICA can't turn a stamp into a name); it comes with the session line, so again after a `/provider` switch. A conversation started otherwise has no such line
- **A restart or a resume** doesn't take the flags again: the conversation keeps what `meta.json` holds


#### The macro harness's tools

FXMacroscope's own commands, as slash commands and tools (3.53.0; the table and the lines are fx-microprotocol's `docs/tool-surface.md`):

- **The commands:** `/microspace-list`, `/microspace-new [--mail CODE] FOLDER`, `/agent-sleep [AGENT]`, `/agent-sleep-idle [MICROSPACE]`, `/agent-wake AGENT`, `/agent-archive AGENT`, `/mail-recipient [AGENT]`, `/agent-relink AGENT [FILE]`, `/mail-deliver`, `/mail-mover-restart`, `/resume-start [AGENT]`
- **`/resume-start`** (040056, mitp's `resume-go` line, feature `line-resume-go`): starts one queued or held agent of the Resumer, or all of them
  - with no agent it sends `all: true`, and only when the harness offers `resume-go-all`: an older harness would read it as a bare go, so the command says so and sends nothing
  - the user's y/N on every call; the tool's description says the user's word only, never in night mode
- **Each sends one line** to the macro harness and says its answer: the `detail`, then the result (an idle pause names who went to sleep and who stayed awake, and why)
- **Listed only when offered:** a tool is listed only when the `harness` line names its feature (`line-pause` and the rest); typed without it, a command says it needs FXMacroscope
- **`/agent-archive AGENT`** (232635, mitp's `archive-conversation` line, feature `line-archive-conversation`): archives an agent of the caller's microspace into `z_archive/`
  - maha does every check: own microspace, exact name, not starred, not the mail recipient, not running (stop it first with `stop-agent-after-turn`)
  - the answer's `detail` says how much kept and waiting mail went where
  - the tool only asks; no y/N, as for the menu's archive
- **`/agent-relink`** without a file repairs the agent's link (`line-repair`); with one, it relinks it (`line-relink`)
- **The gates:** `microspace-list`, `agent-sleep`, `agent-sleep-idle`, `agent-wake`, `agent-archive` and `mail-deliver` run at once; the others, `resume-start` included, ask the user's y/N
- **A refusal** gives `[ERROR: /CMD refused: why]`; no answer in 60 s says it may still be done, to check in FXMacroscope
- **`/m`** is now an alias of `/model`, since the new `microspace-*` and `mail-*` commands made it ambiguous


#### The toolbox built-ins' asks

A toolbox built-in flagged `asks-harness` asks the harness while its call runs (control protocol 12, fx-microprotocol's `tool_ask`; item 122006):

- **Only a call in flight:** an ask is answered only by the exec serving that call; any other id is refused at once
- **Only the tool's own ask:** mitp's `ask_allowed` checks each against its fixed table and the commands table; a refusal is logged (`tool-ask-refused`)
- **The kinds:**
  - `line`: sent to the macro harness with a `req` of its own, as today's tools send it; the answer is the harness's line, whole; a silence (210 s) or a ^C ends only the wait
  - **Each line shows its banner and narration,** as its tool showed them (START AGENT and the rest; another tool's line as the y/N shows it); plain, or stop for a gated line
  - **A `start-agent` line under a `tier`** comes with `provider` and `model` empty, since the toolbox has no config; they are filled from the config before it is sent (arch/leadarch, 2026-12-04)
  - **A tier the config maps nothing for** is answered here, with nothing sent: `start-refused`, reason `bad-model`, its `detail` naming the tier
  - **A gated tool's line** (`set-pacing`'s, an Approve-gated macro command's) first gets the human's y/N, on every ask, with no five-minute pass: an ask always comes from an agent's call (arch/leadarch, 2026-12-04)
  - **Fail closed:** declined, or the gate ended: nothing is sent, and the answer is `ok: false`
  - **`set-pacing`'s refusals come first,** as for its own call: with no pacer offered, or while the human is away, the answer is `ok: false` with the tool's own text, and nobody is asked
  - **A `set-pacing` line is asked as the tool's own call asks it:** the subject is `set-pacing: ` and the change in words (`policy P`, `override P for L` or `back to the policy`)
    - The macro harness takes the yes only for that subject, word for word (item 113452)
    - A line that is no known change is refused before anyone is asked, and nothing is sent
  - `command`: the slash command named for the tool, run through today's gate (`slash_tools::call`); it needs the session, which the toolbox's own calls don't hold yet (item 122005 passes it)
  - `human`, `yes-no`, `progress`, `end`: `ask-human`, `ask-yes-no`, `set-progress` and `end-agent`, as their tools run today
- **`ok`:** whether the harness did it; for a `line`, whether the harness answered (its own `ok` is in the body)
- **The commands table:** every slash command's tool but the macro harness's, with its description, schema, `when` line and gate class; the toolbox offers each as a tool
- **The moved tools:** a toolbox at level 12 runs them
  - **The line tools:** `start-agent`, `list-agents`, the stop tools, `set-pacing` and the macro lines' tools
  - **The human tools:** `ask-human`, `ask-yes-no`, `set-progress` and `end-agent`
  - **The commands:** every slash command's tool but the macro harness's, as `harness-command`
  - The harness sends each call to it as an exec, when the harness offers the tool; the built-in then asks for its line, its human answer or its command
  - **Outside the sandbox:** the exec goes with `sandboxed: false`, and the audit records it so
    - They only talk to the harness over fd 3, so they never needed a sandbox; they ran unsandboxed in the harness before the move
    - The toolbox under `--serve` isn't sandboxed, so this changes what is recorded, not what runs; tests inside the sandbox no longer nest one
    - The list is fixed in code (`moved::runs_unsandboxed`); every other tool keeps its own value
  - **A command needs the session:** a call that holds it lends it to its exec; a call run beside others has none, so the harness's own code refuses it, as before
  - With a toolbox at 11 or below, or a tool the harness doesn't offer, the harness's own code runs it as before, refusals included
  - The model's tool list is unchanged either way
  - The harness's own code for them stays one minor after the toolbox's change, then goes (the tools-in-the-toolbox design)


#### The working directory

Every conversation has a working directory of its own, inside the microspace, starting at the root:

- A top-level `cd` in `run-shell` moves it, as in a terminal, and it persists: the next call, the next turn, a restart, a resume and a switch back all start there. It is kept in the conversation's `meta.json`.
- The file tools resolve a relative path against it, so every tool agrees. Curated scripts still run at the root.
- A `cd` outside the microspace is refused: the directory stays where it was, and the result says why. The sandbox stays anchored to the microspace root, wherever the working directory is.
- **Home** is where an agent starts, resumes and ends each turn (`docs/agent-home.md`): the folder of the agent's package (`<name>.agent/`; `--home` and `start-agent`'s `home` name the folder a new package is made in), and a file agent's is the directory that holds its file, where its package sits (see below). The harness takes the agent home as every turn ends (`[harness] return-home`, on by default); a launch's `--cwd` outranks the home for that start. The turn context's last line shows both: `[cwd: $/ (home)]`, `[cwd: $/docs/ (home $/)]`, and once after a return `[cwd: $/ (home); back from $/docs/ at turn end]`. `$MICA_HOME` is the home as an absolute path in every command's environment. The shipped system prompt says the mechanics; the policy of working in a sub-folder is the user-level `AGENTS.md`'s.
- **Starting elsewhere:** `fx-microharness --cwd DIR` launches at the microspace root but starts the conversation in `DIR` (relative to the root, or absolute inside it), on either core. A new conversation starts there; a resumed one moves there, overriding its saved directory, since you asked for it now. `DIR` is checked as a `cd` is: an existing directory inside the microspace once symlinks are resolved. Anything else is a usage error (exit 2) before the session starts. This is how a front end opens a session "in a subdirectory": MICA itself must always run at the microspace root.
- The AI is told it on every tool result's `cwd:` row (`cwd: $/docs/`), on the result of a `cd` that moved it (`working directory is now $/docs/ (it persists)`), and with every message you send (`[cwd: $/docs/]`), so it never drifts. It is never in the system prompt, which stays fixed and cached.
- **Apart from your words:** the harness's own lines for a turn (the session line, the time, the editor, the file and the working directory below, and a note when MICA has just restarted) are sent and filed apart from what you typed: your message's `text` is your words alone, and the lines are its `context`. The model gets them in a `<turn-context>` block after your text (a blank line between the two blocks), so a front end shows your words without stripping anything. A line the harness sent on its own account (`origin` `mail` or `harness`: the nudge about waiting mail, a carry-on after a restart) is not your words: the model gets it as one `<turn-context>` block whose first line is `[harness: ...]`, and no block of your text, and the system prompt says such a turn is the harness's. A conversation filed before this, with the lines inside the text, loads and resends unchanged.
- **The session line:** the first message of a session also carries, just before the `[cwd: ...]` line, what runs it: `[session: fx-microharness v1.65.0 (macos/aarch64), provider anthropic-opus (claude-opus-4-6)]`. It comes again whenever that changes (a `/provider` switch, another conversation) and after a refused message is taken back. The version and the provider used to sit at the end of the system prompt; there, every release and every provider switch rewrote the whole cached conversation.
- **The time:** every message you send (and every turn the harness starts itself, such as a mail nudge) also carries the current date and time, on its own line directly above `[cwd: ...]`: `[now: 2026-11-18 23:41:07+11:00 (Wed)]`. It is this Mac's local zone, offset-aware, taken when the message is sent, so the AI knows the date, the time and how long a long session has run, and does not guess. It is never in the system prompt (that would break the prompt cache).
- **The place:** when a macro harness knows where the human is (from their iPhone, fx-microprotocol's `docs/place.md`), a turn's context carries a `[place: ...]` line above `[now: ...]`: `[place: -12.34567, 123.45678 (±12 m); Perth, Western Australia, Australia; time zone Australia/Perth; from the iPhone at 22:41+08:00]`.
  - **When it is written:** on the first message of a conversation (and after a switch), after a compaction or a retracted message, when the place moved over 100 m or changed locality or time zone since the line last shown, and once when the place is withdrawn (`stale`, `off` or `other`); a still agent carries its line in the history, so it is not repeated.
  - **`[agent] place`** sets how much the line says: `precise` (the default), `time-zone` (the zone alone, and only a zone change is news) or `off` (nothing reaches the conversation). Unlike every other key the narrowest value of all the config tiers wins, so a committed file can narrow it, and never widen what a `.local` file narrowed.
  - **Kept in memory only:** MICA never writes a place to stderr, a log or a file of its own; the one place text on disk is the `[place: ...]` line, which the conversation's JSON keeps with the rest of the history, as the session's other context lines. A restart carries the place over a pipe the exec inherits, never in the environment (which other processes of the user can read), and at `time-zone` only the zone, with no coordinates or names. A withdrawal is told once to a conversation that may hold the place (this process showed it, or it is unknown, as after a compaction, a resume or a restart); a restart carries a withdrawal too, without coordinates, so it is told after the restart. A level widened between sessions shows no coordinates until the place next moves. A terminal MICA, or a harness that did not offer `place`, has none.
- **The shells resumed:** after a relaunch, the toolbox's `shells-resumed` event (through the toolhost) puts `[shells resumed: now-wave (while true; do sleep 300; done)]` after `[place: ...]`, once, in the session's next turn; a switch before that turn carries it to the new agent, since the shells run on in the session under it
- **The human's editor:** a front end with the file editor or viewer (the macro harness) sends what the focused one shows with the message, and it goes just before the `[cwd: ...]` line, so "this file" and "this text" mean something: `[editor: $/src/main.rs, lines 42–48 (42:5–48:20) selected:` and the selected text in `«»`, or `[editor: $/src/main.rs, cursor at 120:1]` with nothing selected, or `[viewer: $/docs/c1.svg]`; then `[also open: ...]` naming the other open editors. The file's revision follows the path when the editor sends it (`[editor: $/docs/notes.md, rev 7, ...]`; a file session's always does). Over 4 KB of selected text is left out, with its line count, and the AI reads the file. It is in the record as the AI saw it.
- Front ends are told it too, with the home (the `cwd-changed` event), to show it.
- Your own `$` and `$$` lines share it: they run there, and a `cd` in one moves the AI's directory too, with the same refusal outside the microspace (shown to you as a warning). The AI sees the change on its next turn line.


## Implementation


### The folder agent's shells

When the agent's toolbox holds its shells (`held::on`, which is `toolhost::holds_shells`), `tools::shells::offered` is true, and the agent's commands go to those shells as `exec`s (fx-microprotocol's `docs/shells.md`):

- **The tool list:** `dispatch::model_tools` ends with `shells::tools`, which rewrites `run-shell`'s description and adds its `shell`, `name` and `resume` arguments, rewrites the twin's, and puts `shell-wait` and `shell-interrupt` right after the twin
  - **Recomputed every turn,** so the tools change on the turn after the link comes or goes
  - **Names:** `run` checks a name with `shell::is_valid_label` before anything is sent, and sends it on the exec (never for the twin)
  - **Ids:** `id_of` turns a shown name (`sandboxed-2`, `unsandboxed`) into its id; anything else goes as given
- **Resume:**
  - **`resume_refusal`** runs in `run` after the shell-`!` check, so before the twin's approval: `unsandboxed`, a missing `name`, more than one non-blank line
  - **With no held shells,** `shells::run_tool` catches a `run-shell` with `resume: true` itself, so nothing runs
  - **The exec** carries `resume: true` only when the call gave it; the toolbox adds the `resume: yes` row
  - **The note:** the toolhost hands the toolbox's `shells-resumed` to `shells::resumed::heard`, held in memory; `cores::link::context_lines` takes it once through `resumed::turn_line`, whichever conversation the turn is
- **A call:** `dispatch::run_tool` gives `run-shell` (either form), `shell-wait` and `shell-interrupt` to `shells::run_tool` first; it returns None without held shells, and the call goes on as before (`tools::run_shell`, the executor spawn)
  - **The twin** gates as `spawn_executor` does (the five-minute pass, `gate_unsandboxed`), then sends `sandboxed: false`; the toolbox picks shell `!`
  - **The exec** goes through `held::run`, `held::wait` and `held::interrupt` (`spawn_executor`, ungated, waiting the timeout plus `ANSWER_MARGIN`)
- **Replayed lines:** `conversation::replay` ignores `shell-result`, `shell-refused` and `shells-resumed`, from a harness that still sends them
- **The result** is the toolbox's, rows and all; its `cwd` moves the working directory as any toolbox reply's does
- **The hello's ports:** the macro harness needs the session proxy's ports, so `entry` runs `netproxy::launch` before `jsonl_mode::start` sends the `hello`, whose `proxy` is `netproxy::ports()`; the launch says nothing, and `start_session`'s `netproxy::start` reports what it found (a failure, the warning when the chain needed a proxy) once the session speaks
- **Tests** (`tools/shells/tests.rs`) set `held::HOLDING` (tests only) and read the exec the fake toolbox was spawned with; `shells::test_harness` stays for the other wire tests (agents, pacing, the emergency provider)


### Starting agents

Under a harness whose `harness` line names `start-agent`, in a folder or a file session, `start-agent` and `list-agents` (`tools/agents.rs`) send the wire lines of fx-microprotocol's `docs/agent-starting.md`; a missing feature hides them from the list and a call says it needs FXMacroscope:

- **The tool list:** `dispatch::model_tools` wraps `agents::tools` outside `shells::tools`, which puts the two after `shell-interrupt` (else after the twin); `dispatch::run_tool_with` offers a call to `agents::run_tool` before the shells'
- **The wait:** `agents::ask` uses the shared ask-and-wait helper, `waiter::Waiter` (as do `agent_command`, `tools/pacing`, `tools/macro_lines` and `emergency_provider/remote`), with the shells' `send` and `call_id`: it files the call's id as `req` in its `WAITING`, sends `Event::ShellRequest` carrying `start-agent` or `list-agents`, and waits `START_WAIT` (210 s, over maha's 195 s hold of a start reply) or `LIST_WAIT` (30 s) for `agent-started`, `start-refused` or `agents`. `shells::heard` hands what isn't a shell answer to `agents::heard` (replay's agent-answer arm too); an answer for no waiting call is dropped
- **The listing:** `agents::sections` puts the active entries first, then the inactive ones under their lines; `agents::entries` writes a line per `AgentEntry`; its optional `file` (fx-microprotocol 5.6.0, set for an active file agent) adds `, file PATH` after the state, and the `list-agents` definition says that agent's address can be mailed
- **The stop tools:** `agents::tools` appends `stop_definitions()` to its own; `agents::stop` sends `Event::StopAfterTurn` or `Event::CarryOn` (mitp 7.1.0) and waits `STOP_WAIT` (30 s) for `stop-answer` (to `agents::heard`, from `shells::heard` and replay). `ok` gives the done text; a refusal passes on `detail`; a timeout says to check `list-agents`; a ^C is the plain interruption
- **The state in the listing:** `entries` takes `AgentEntry.status` (mitp 7.13.0) through `status_words`: `AgentStatus::name()`, then the stop mark the name doesn't say
  - `Stopped (by …)` and `Stopped (has mail) (by …)`; another state with a `stopped` mark (Failed wins) adds ` (stopped by …)`
  - a `pending` mark adds ` (stops after this turn)`, except to `Stopping after turn`
  - who stopped it comes from `stopper` (the human's marker is the user, `<address>/<stamp>` its address)
- **The fallback:** no `status`, or `Unknown`, goes to `state_words`, today's words from `state` and `stop`: `stopped` shows `stopped (by …)`; `pending` adds ` (stops after this turn)` to the state; a stop state this build doesn't know shows none
- **All, and refusals:**
  - `ALL` (`all`) is sent as the `microspace` like any other, and the harness lists the whole macrospace.
  - `agents::grouped` heads each microspace's lines with the CODE of their addresses, in the order given.
  - An agent whose address has no CODE goes under "(no address):".
  - A `start-refused` answer to a listing goes through `list_refused`, not the start's `refused`.
  - `unknown-microspace` names the microspace and passes on the detail.
- **A start can't be taken back:** a timeout or a ^C ends only the wait, and the result says to check `list-agents`; a ^C in `list-agents` is the plain interruption. The first message is the harness's, sent as a `line` with the origin `agent`
- **The launch flags** (`entry::Args`: `name`, `pin_provider`, `pin_model`, `starter`, `role`; `parse_args` takes both `--x V` and `--x=V`) need no CONVO (a new conversation) and are a usage error with `--file` or `--scratch`; `run_main` calls `refuse_starting_flags` before the session starts: a taken name (`Store::holder_of_name`, comparing slugs) or a pin that doesn't resolve (`providers::resolve_launch_pins`, the resolution of `/provider` and `/model`) is a `Fatal` with text. `start_session` then names the conversation (`conversation::name_as`) and, for a new one, writes the pins (`providers::write_launch_pins`) and `starter`, `role` and `started` into `meta.json` (`Meta::set_extra`; they live in `Meta.other`, which keeps unknown keys). `restart::argv_for_restart` drops the flags: a resumed conversation reads them from `meta.json`
- **The macro harness's tools** (`tools/macro_lines.rs`): mitp has no types for these lines, so they travel as raw JSON
  - **Out:** `Event::HarnessLine { line }`, which `events::to_wire_line` writes as-is (it has no `WireEvent`)
  - **In:** `jsonl_mode::parse_inbound` turns a `tool-answer` into `Inbound::ToolAnswer`, which goes to `macro_lines::heard`, matched by `req`
  - **The registry:** `macro_lines::COMMANDS` holds each command's features and usage; `slash_tools::tools` lists a command's tool only when `macro_lines::offered`; `line_of` also checks the exact line's feature
  - **Typed fields:** a `Kind::Named` field is one word, sent as `--NAME VALUE`
- **The built-ins' asks** (`tools/tool_asks.rs`): `toolhost` hands each ask to `tool_asks::answer` with the tool being served (`events::current_tool`)
  - **A line's answer** comes back by its `req`: `jsonl_mode` tries `tool_asks::heard` before `macro_lines::heard`, and `replay::answer` tries `tool_asks::heard_request` first, for the answers that arrive as requests (`agent-started`, `pacing-answer` and the rest)
  - **Only answers match:** `heard_request` takes only the answer variants (`tool_asks::is_answer`); a command to this harness such as `rename-agent` is never taken, whatever its `req`
  - **The gate:** `tool_asks::gated_line` says which tools' lines get the y/N (`gate_no_pass`); a `set-pacing` line checks `pacing::refusal` first, which the tool's own `pacing::call` also uses, then asks with `pacing::subject` of `pacing::said_of` (the change read by `pacing::known_change`), as `pacing::call` does
  - **The commands table** is `slash_tools::commands`
  - **The tier's pair:** `tool_asks::fill_tier`, through `tool_asks::tier_pair` (which `start-agent`'s own call also uses); the banners are `tool_asks::banner_of`
- **The moved tools** (`tools/moved.rs`): `dispatch` tries `moved::run_tool` before `agents::run_tool`
  - It routes a call only while `toolhost::holds_tools` (level 12 and up) and the tool is offered (`agents::unavailable`, `pacing::refusal`, `macro_lines::offered`; a human tool always; a command only when the call holds the session)
  - The call goes through `spawn_executor_lending`, unsandboxed (`moved::runs_unsandboxed`), with no gate there: the built-in's ask gets the gate
  - **Where it runs is one value:** `dispatch::Normal::sandboxed` feeds the audit's `sandboxed`, the banner and the conversation's `tool_call` entry; `unsandboxed` stays the gate's and the pass's
  - **The session:** `dispatch::run_normal` passes its session down, through `toolhost::exec_lending` to `answer_waiting`, so `tool_asks::command` can run the slash command
  - Otherwise `agents::run_tool`, `pacing::run_tool`, `macro_lines`' slash tools, `slash_tools` and the human tools' own code run it, the path for a toolbox at 11 or below, kept one minor
- **The agent line:** `cores::link::agent_line` builds `[agent: DIRNAME, address CODE/NAME]` from the conversation's path and `audit::current_address` (the `[mail]` address of the microspace's `config.toml` and the name macromail resolves, as `audit::who_for` gives the audit trail's writer: the slug of the meta `name`, else of the folder; no address when there is no mail, or before the config is loaded); `context_lines` puts it right after the session line, before the started line, whenever it sends the session line. `SESSION_SENT` keys on the conversation path, so a rename or a switch sends it again. No micl change: the line rides the turn context under every core. `conversation::find` takes `.` and `current` for the current conversation, so `/rename-agent current <name>` works
- **The header line:** `cores::link::started_line` builds `[started by: CODE, role: R]` from `meta.json`; `context_lines` puts it between the session line and the cwd lines whenever it sends the session line. The starter is shown as its code, the part before `/`, because a stamp can't be resolved to a name here
- **`set-pacing`** (`tools/pacing.rs`): listed by `pacing::tools` after `list-agents` only when `viewer::harness_offers(pacing)`; `pacing::run_tool` is tried after the agents' in `dispatch`. `change_of` takes exactly one form and runs the wire type's `check()` before the gate; `super::gate` is the human's y/N; the `req` is a `call_id`, waited on in its `waiter::Waiter` (`pacing::heard`, from `shells::heard` on `pacing-answer`). `AWAY` is set by the entry loop at each prompt (`set_away`, with the title's `away`), which the tool reads. The protocol bits are `Event::PacingSet` and `Request::PacingAnswer`; `microharness-events`' `from_wire` drops them, as it does `start-agent`
- **`reminder-set` and `reminder-cancel`** (`tools/reminders.rs`; their descriptions say a reminder fires only while the agent is active, and cancel's listing marks an off one `(off)`; the design is fx-agents-arch's `docs/2026-12-03-sidebar-rows-and-names-design.md`, the store fx-microtoolbox's `reminders.rs`):
  - **Listed** by `reminders::tools` after `set-pacing` (else `list-agents`) only when `conversation::package()` is some and `viewer::harness_offers(reminders)`; both are harness tools by place (`harness_tool_names`), with no `unsandboxed`
  - **Run** by `reminders::run_tool`, tried after pacing's in `dispatch`: `spawn_executor` hands the call to the toolbox, which runs these two outside the sandbox and finds the package from the agent's env vars (`MICA_HOME`, `MICA_AGENT`, `MICA_MICROAGENT_CONFIG`)
  - **Told:** a set, or a cancel with an `id` that the toolbox did (its answer starts `reminder ` or `cancelled `), sends `reminders-changed`; an `error:` answer or a bare list sends nothing
  - **Arrived:** `jsonl::prompted_from_wire` hands each line's `reminder` to `reminders::arrived`; the prompt loop (`entry::repl`) takes it with the line (`take_arrived`), as it takes the origin
  - **Kept with the line:** a line a usage limit holds (`held_lines`) or the cold gate cancelled (`held`) keeps its reminder beside its origin, and gets it back when released or restored
  - **Ran:** a line that goes to the core hands its reminder to `reminders::for_turn`. `link::turn` calls `reminders::turn_started` right after `follow_package_at_turn_start`, so a moved package is named where it is now
  - **A command in a reminder is not run:** a reminder's line that starts with `/` or `$`, or is a bare `quit`, reaches the AI as text, after a notice (`entry.rs` `may_command`, 164646)
  - **Ran with no turn:** a reminder line that starts no turn (a kept line a typed one replaced) is marked ran at once (`ran_without_turn`); maha never says a reminder twice, so a missed ran would stop it
  - **A known gap:** an agent that quits, restarts or switches while a reminder's line is held drops it unmarked, so that reminder stops
  - **The call:** `fx-microtoolbox reminders ran --package P --id X` (the agent's env vars, stdin null), killed after 10 s (`tools::output_within`), a failure said as a warning notice, then `reminders-changed` whatever happened
  - **The old scheduled prompts** (`schedule-prompt`, `cancel-prompt`) are gone; their answers, should one arrive, are ignored (`replay`)
- **A reminder that runs a call** (`tools/reminders/call.rs`, `reminder_run.rs`; the design is fx-agents-arch's `docs/designs/2026-12-08-100857-reminder-runs-script-design.md`):
  - **Offered:** `reminders::calls_offered()` is `offered()`, the harness offering `reminder-calls` and the toolbox listing it (`--features`, asked once per toolbox); then `reminder-set` lists `call` and `timeout` and no longer requires `prompt`; without it a `call` or `timeout` is refused with `nothing was set`
  - **`fx-microharness reminder-run --package P --id X`:** a short-lived process, no core, no model, no conversation lock; prints one `ReminderRun` as JSON; exit 0 when it printed one, 1 for a reminder it cannot read or that has no call, 2 for a usage error
  - **No screen (D2):** `call::run_without_screen` turns on `NO_SCREEN`; `tools::gate_through` then declines any ask (`refuse_ask`) and notes it, so the run ends as `needs_session` with nothing run and no audit entry; a Chrome tool (never passes) is `needs_session` before it starts
  - **In the session:** `entry::repl` calls `call::in_session` for a reminder's line before any model turn; a quiet run starts no turn, any other makes the line (`call_text`); a session started only for a quiet run ends (`end_agent::end_quietly`, with no one-hour auto-archive)
  - **Same call, same gate:** the stored call goes through `dispatch::normalise` and `run_normal` (a run-shell through `tools::run_shell` with a fresh sandboxed shell and the reminder's timeout); `unsandboxed` is kept only when exactly `true`; `timeout`, `shell`, `name`, `resume`, `filter`, `head` and `tail` are dropped from a stored run-shell call
  - **Proxy (D4):** `reminder-run` forces `web-reads` to `block` (`netproxy::force_block`)
  - **Record:** `reminders ran` as the call starts (in the session) or once it ran (`reminder-run`); then `reminders exit --id X --code N` (a timeout is `-1`); one audit entry (call id `reminder: ID`)
  - **Pile-up:** a tick that arrived while the same reminder's call ran in the session is marked ran and not run again
  - **A result's exit:** `run-shell`'s `exit code:` row; a script's result has none, so `error: ... (exit N)` is that exit and any other text is exit 0 with the text as stdout
- **Tests** (`tools/agents/tests.rs`, `tools/pacing/tests.rs`) use the same `shells::test_harness`; `tools/reminders/tests.rs` adds the fake toolbox (`tools::tests::Ctx::toolbox`); `tools/reminders/call/tests.rs` and `reminder_run/tests.rs` cover the call
- **`end-agent`** (`end_agent.rs`; no wire line, no harness feature): `end_agent::tools` wraps `agents::tools` in `dispatch::model_tools` and adds the definition after `list-agents` (else `shell-interrupt`, else the twin) only when `offered()`: not `file_mode::active()` and `meta.json` has `starter` (`Meta::extra(STARTER_KEY)`). `dispatch::run_tool_with` hands the call to `end_agent::call`, which checks, in order: offered, already pending, `restart::pending()` or `slash_commands::deleting()`, `shells::busy_shells()` (the keys of `STARTED`: a shell with a command still running), `mail_check::unread()` (`fx-macromail check` from the microspace root, ignoring the end-of-turn switch and the notified set; no mailbox, or a check that can't run, counts as none). Then it sets `PENDING` (the reason) and answers. At the prompt loop's `ending`, after `record::close` and before `release_lock`, `mark_ended` writes `"ended": {"at": <RFC 3339, local offset>, "reason": "end-agent"}` in `meta.json` (`Meta::set_ended`, mitp's `packages::Ended`); a failed write is a notice and the end goes on. `conversation::touch` (at a start, a resume, a switch and every turn) clears `ended` and `archived` (`Meta::clear_done_marks`), so mail that wakes an ended agent keeps it from being archived. It is a `Kind::Barrier` in the link's schedule like any tool not pinned read-only
- **`set-progress`** (`progress.rs`; the wire type and event are fx-microprotocol 5.13.0's `agents::AgentProgress` and `ui_events::Event::AgentProgress`): `progress::tools` wraps `end_agent::tools` in `dispatch::model_tools` and always adds the definition after `list-agents` (else `shell-interrupt`, else after the builtins, which stay first and static); `dispatch::run_tool_with` hands the call to `progress::call`. The value is `meta.json`'s `progress` key (`Meta::update` on `m.other`, as `workdir::write_cwd_id`; `progress::current()` reads it), `at` is `LocalTime::now().ymd_hms_offset()`. `call` holds one lock for its read, compare and write (calls overlap on worker threads), refuses (the reason in the result, nothing stored) a missing or non-whole `done`, a `total` under 1, `done > total`, and trims the label to one line of at most `LABEL_MAX`; the same `done`, `total` and `label` again are stored with a fresh `at` and announced (a repeat keeps a viewer's bar from dimming); `store` returns its error (`error: progress not saved (...)`, nothing announced). `announce()` always sends `Event::AgentProgress(current())`, none included. `at_start()` (`conversation::sync_id`, straight after `workdir::announce`, so at the start, a resume and every switch) drops a value older than a day, or whose `at` doesn't read (`epoch_of`), then announces; `at_turn_end()` (`link::turn`, after `urgent::clear`) clears a `finished()` one. `set-progress` is in `toolhost::READ_ONLY_TOOLS`, so the schedule runs it as a `Kind::Read` beside the other calls of a block, and the claude core's MCP server marks it `readOnlyHint`. `Event::AgentProgress` is the harness's own: `from_wire` drops one from a core, and the terminal UI draws nothing
- **The exit:** `entry::repl`'s loop top calls `end_agent::at_prompt(mail_line, notified, mail_check::unread)` (which ends with `ending()`; with an end pending it looks at the mail again, and unread mail clears the end, notes `[agent not ended: mail arrived]` and makes the mail line for the next turn (`mail_check::notice`; unless the turn's end already made one: that line is kept, and `notified` learns only what it names, so the next follow-up names newer ids), so mail arriving after the call or the turn's last check is not lost) after `slash_commands::ending()` and `restart::restarting()`, so it runs after the turn's reply and before the prompt or a mail follow-up line. It does what `say_bye` does (`set_slash_live(false)`, `record::close()`, `release_lock()`), notes `[agent ended: REASON]` and returns 0; the shutdown that follows is the usual one. `slash_commands::run_deferred` stops when it is pending, and `slash_commands::reset` clears it
