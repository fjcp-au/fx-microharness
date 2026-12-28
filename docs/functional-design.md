# FX Micro-agent functional design

What fx-microharness is and does, seen from the outside: an overview, with the behaviour of each topic in its own design below (each also holds that topic's implementation). The architecture and the modules are in [technical-design.md](technical-design.md).

[features.md](features.md) inventories the shipped functionality --- one concise bullet per feature, organised by area. Unbuilt ideas, known bugs and security risks (always separate from design) live in the suite's one product backlog, in fx-agents-arch's `docs/product-backlog/` ([index](../../fx-agents-arch/docs/product-backlog/_index.md)); new items, or changes to existing ones, go to `arch` by macromail (a title and a description), and arch files them. Historical design deep-dives from the Python era (context management, the remote monitor, sandbox escape-testing campaigns) live in that repository's archive and are not carried here.


## The designs by topic

Each topic's design holds its behaviour and its implementation together:

- **[Agent loop](agent-loop-design.md):** the turn as the human sees it, and the harness's side of it: the conversation record, how a turn ends and resumes, the provider and model binding, and what the harness tells the core
- **[Tools](tools-design.md):** the tools the model has, the folder agent's shells, starting other agents and the working directory
- **[MCP and Chrome](mcp-design.md):** mCP servers, loading tools on demand (tool search), and the Chrome tools
- **[File agents](file-agents-design.md):** file agents (editor and viewer agents): what they are offered and how a file session runs
- **[Configuration](config-design.md):** the config tiers, providers and models, a fresh install, a broken config and safe mode
- **[Sandbox](sandbox-design.md):** what the sandbox allows and denies, the rules' semantics, how the toolbox and the proxy enforce them, and the threat model
- **[Human control](human-control-design.md):** the human's control of a running agent: the gates (approval, prompt, question), interrupts, and the audit entries the gates write
- **[Context and usage](context-and-usage-design.md):** context management (idle compaction, cold resume), the usage limits and what happens at one, why MICA reports no workers, the Claude accounts and starting the next window, as the human sees them
- **[System prompt and rules](prompt-and-rules-design.md):** how the system prompt is assembled: the instruction files, rules and skills, rules on demand and unchanged re-reads
- **[Slash commands and agents](slash-commands-design.md):** the slash commands (tab completion, starring, staying awake, resuming after a cut-off turn), and managing agents: viewers and editors, deleting, renaming and listing them, the agent store, anonymous and scratch microspaces, and the launch flags
- **[Records](records-design.md):** what the harness keeps: the conversation on disk (an agent's memory), the audit log, the usage log and the session log


## What it is

fx-microharness is a minimal agentic coding harness: a terminal agent --- a conversation with a large language model --- that can act on your machine through a small set of tools --- reading and editing files, running shell commands, fetching web pages --- inside a sandbox whose rules you own in config. There is no GUI, no plugin system and no server to deploy: one command starts an agent, making it active (`fx-microharness`, or its aliases `mica`, `fx-microagent` and `microagent` --- the last two its earlier names, kept for callers such as direnv `.envrc` files running `fx-microagent --export-env`), `Ctrl-D` or `/quit` ends it, making the agent inactive.

**The words** (the suite's glossary is fx-agents-arch's `docs/concept.md`, "Words"; this repo's code, its storage, its wire and its commands keep their older names for now, and this document says "conversation" or "session" where it quotes them):

- **agent:** a conversation and what runs it, one thing; **active** while it runs, **inactive** otherwise; a **folder agent**, or a **file agent** (an **editor agent** or a **viewer agent**), by what it is associated with
- **conversation:** the agent's memory, the saved dialogue (`.microspace/agents/`); **transcript:** it, as shown
- **session:** a technical word only: one active spell of an agent, a run of this harness, the protocol's unit
- **verbs:** new agent (`/agent-new`), resume, stop, archive, delete (`/agent-delete`)

The design center is the loop: **you prompt, the model decides, the harness executes what it's allowed to, the model sees the results and decides again** --- until it answers in plain text. Everything else exists to keep that loop safe, cheap and legible.


## Getting started

A microspace is a directory holding a `.microspace/` subdirectory --- its config, rules, scripts and conversations. That is the only accepted name; `--init` creates it.

```text
$ fx-microharness

mica 1.27.1 anthropic-opus 0%> add a --provider flag to the CLI
```

Startup prints nothing --- the app name, version, provider and model all live in the prompt itself (`{APP} {VERSION} {PROVIDER}`), and the network proxy (`fx-microproxy`, started with the session) is assumed (only its failure warns, at session start). One standing startup warning exists: when the installed binary's version differs from the running one (an install after this session launched), the harness says so --- a running session never hot-reloads, so the fix is a restart; an unreadable installed version stays silent (a convenience, never a gate). A resumed conversation notes `Resumed N entries from '…'` (with `, M earlier ones left out` past the replay cap), then replays the current segment's entries --- the human's messages, the replies, tool calls and results, shell runs, notices --- so the session opens on the conversation as it was. The replay is capped: the last `[agent] replay-entries` entries (default 300), and tool output over `[agent] replay-field-bytes` (default 4096) cut to its start and end; the record on disk stays whole. The terminal prompt is a template you configure --- `conversation.prompt`, which the shipped defaults set (tier 1, below); the harness refuses to start when no tier sets it. Tokens `{APP} {APP-ABBR} {VERSION} {PROVIDER} {CONVO-TIME} {CONTEXT-USED} {HOSTNAME} {CWD-NAME} {CONVO-CWD} {NEWLINE} {BEGIN-UNDERLINE} {END-UNDERLINE} {BEGIN-GREEN} {END-GREEN}` are substituted on each render (`{APP}` is the full name, `fx-microharness`; `{APP-ABBR}` its short form, `mica`; `{CONVO-TIME}` is the conversation's ID: its slug when named --- `locking` of `2026-01-03-140509+0100-locking` --- else the stamp time; `{CONVO-CWD}` is the conversation's working directory, from `cwd-changed` --- `$/` at the root, `$/docs/` below --- rendered by fx-microscope; the green pair re-opens the harness's prompt colour after a `{NEWLINE}` --- readline repaints only from the cursor, so the second line of a multi-line template would otherwise lose it); anything else in braces passes through verbatim, with a startup warning naming the unknown tokens. The harness paints the whole prompt green and renders the underlining where the template asks for it. Missing API key or invalid config refuses to start with a pointed error naming the file and key to fix.


## Shell escapes

Two prompt prefixes run a line in your own shell, on the host, without the model:

- `$command` runs `command` with `zsh -ic` --- interactive, so `~/.zshrc` is sourced and your aliases and functions work --- in the microspace root, with output straight to the terminal. The line goes to zsh exactly as typed (one argument, no escaping by the harness), so quoting, `;`, `&&`, pipes, globs and `$VAR` behave as at your own prompt. Nothing reaches the conversation. A non-zero exit prints `[exit code N]`.
- `$$command` does the same, then adds a user message to the conversation shaped like a terminal paste: `$ command`, the output (stdout and stderr interleaved, colour codes stripped, capped at the tool-result budget), and `[exit code N]` when it failed. It goes to the model with your next message; a bare Enter sends it alone.

Both are unsandboxed and unprompted: you typed them, so they run with your authority --- the model has no path to either. Each line is its own zsh process: a `cd` (or `export`) dies with it, and the harness's own directory never changes --- use `$cd sub && ls` to work elsewhere. zsh runs with job control off (`+m`), so it never takes the terminal from the harness. `Ctrl-C` kills the command (reported as `[exit code 130]`, as a shell would) and returns to the prompt; a second `Ctrl-C` at the prompt quits as usual. The session log records each command (not its output).

Tool results open with a `cwd:` row (where the child ran --- the microspace root) and are truncated to a character budget so one noisy command cannot eat the context. `>>` starts a multi-line prompt block, ended by a line reading `EOF` or by `Ctrl-D` (which submits the block as it stands).


## The JSONL protocol

Every session speaks JSON Lines on stdio, for a front end such as FXMacroscope (the macOS app that runs many sessions side by side, locally and over ssh) or the terminal UI: the core sends events (an answer, a notice, a tool banner, a title activity) and gate requests (the prompt, an approval, a question), and the front end sends back the human's submissions and gate answers, and `interrupt`. The front end owns all drawing, notifications and sounds; the conversation, the gates' verdicts and the session log stay in the core. The first line is a `hello` with the protocol version, and stdout never carries anything but protocol lines.

`$` and `$$` cross the wire as the `shell` gate: the front end runs the escape itself, wherever the human's shell is (locally, or over ssh for a remote session), and sends back its output; `$$` then files it into the conversation. The core never runs an escape: a front end that can't answers `eof`, nothing runs, and a notice says so. Closing stdin ends the session promptly, saving the conversation as an interrupt leaves it. The wire is specified in [protocol.md](protocol.md).


## Emergency MICS

A frozen copy of a MICS that works, to start when an update breaks the installed one.

- **Save it** with `fx-microharness --save-emergency`, by hand, only when the installed MICS is known to work (after checking a release). It takes no arguments
- **What it copies:** `fx-microharness`, `fx-microtoolbox`, `fx-microproxy` and `fx-microscope` from beside the running binary into `$(user-state)/emergency/bin/`; the shipped defaults and `SYSTEM-PROMPT.md` into a config root of its own (`emergency/config/fx-agents/`); a `microspace.local.toml` choosing one Anthropic API provider (`anthropic-opus`, no Claude Code core); and that provider's API key, copied from the live credentials into the copy's own `secrets/credentials.toml` (mode 600). Nothing in it reads the shared protocol checkout, the installed programs or the live config
- **It refuses, changing nothing,** when a sibling is missing or the live credentials hold no `anthropic-opus` key; the previous copy is kept as `emergency.prev/`, and a failed save leaves both alone
- **The launcher's first name** was `mix-emergency`: a save removes an old `~/.local/bin/mix-emergency` when it starts with the save's own `# written by fx-microharness --save-emergency` line, and says so
- **Start it** with `mics-emergency` (written to `~/.local/bin/` by the save), in the current folder, as an anonymous session: it points `XDG_CONFIG_HOME`, `XDG_STATE_HOME` and `XDG_CACHE_HOME` at the copy and runs the copy's `fx-microscope --anonymous` (the harness itself is protocol-only, so the terminal UI is what runs). `mics-emergency --prev` runs the copy before; `mics-emergency --check` prints each binary's version and loads the config without calling a model; other arguments go to `fx-microscope`
- **Its folders are denied to a sandboxed agent** (the copy holds the API key; see [sandbox-design.md](sandbox-design.md), "The emergency save's folders are denied"): so `mics-emergency` and `mics-emergency --check` run outside the sandbox, by hand or with `unsandboxed: true`
