# FX Micro-agent features

A minimal agentic coding harness


## Startup

- One command to start an agent (make it active) from the CLI
- Launch directory must have `.microspace/`, and never be the home directory
- Invalid config prevents startup, naming the file, line and fix (and the nearest known name for a typo), and saying how to start in safe mode
- Safe mode: the broken parts listed at the top, a working provider found, the sandbox on the built-in defaults (never looser), `[SAFE MODE]` on the prompt
- Startup warning if the installed binary differs from the running one


## Launch surface (CLI)

- `CONVO` opens a conversation by name, prefix, slug, six-digit time or a file agent's path; `CONVO -` starts fresh
- `--provider NAME` overrides the provider; `--model NAME` (`-m`) the model (a name, a fragment or a raw id)
- `--export-env` prints `[toolbox.env]` as `export` lines
- `--set-title TEXT` sets the tab title and exits
- `--init USER|MICROSPACE|ALL` scaffolds config; `--force` refreshes
- `--check` validates config and setup, and prints a `Levels:` table (what the user, macrospace and microspace levels each hold) and the `Prompt:` tree
- `--check-clashes [--microspace PATH]` lists the rule, skill, script and MCP-server names defined at two levels of a microspace (the current one by default), and the MCP servers still waiting for an OK; each refusal is a `ROOT: MESSAGE` line, exit 1 when any
- A name defined at two levels refuses the start (rules, skills, scripts, MCP servers); a macrospace's or microspace's MCP server loads only when a `.local` file OKs it (the config reference, microskills' `config-reference.md`)
- The user's and macrospace's `microspace.local.toml` and `SYSTEM-PROMPT*.md` are write-denied at the head of the rule chain; start-up and `--check` warn of a declared rule that makes any config file of a level, or another microspace's dotdir, writable, and refuse the start when it makes an OK'd server's defining file writable
- `--safe-mode` starts with a broken config's bad parts left out; `--provider-url URL --model MODEL` gives it an endpoint
- The session itself is the JSONL server on stdio


## The prompt

- Mandatory configured template
- Token substitution
- Unknown tokens pass through, with a warning
- `>>` opens a multi-line block
- Readline history and editing


## The conversation loop

- Streaming replies
- Thinking goes to the log only, one dot per line
- Turns continue through tool calls
- `Ctrl-C` interrupts the current call
- `Ctrl-D` ends the session
- Every reply and tool result saved as it lands
- Cut-off and truncated replies never saved
- Malformed tool arguments repaired on load
- Bare Enter resends


## Shell escapes

- `$command` runs in your zsh, unsandboxed, output to the terminal
- `$$command` also adds it to the conversation
- Each line its own zsh process
- Bare `$` or `$$` prints usage


## The JSONL protocol (the session's wire)

- The protocol of [protocol.md](protocol.md) on stdio: every session speaks it
- First line is a `hello`
- `$`/`$$` cross as the `shell` gate: the front end runs the line; the core never does (answered `eof`, nothing runs and a notice says so)
- `interrupt` cuts the running turn
- Every tool row carries its call's id (`call`), the model's own
- A running command's output streams as `tool-output`: ANSI stripped, at most 4 a second, the last 16 KiB to a late watcher; display only
- Closing stdin ends the session; an answer queued before the close still gets its turn
- [protocol-session.jsonl](protocol-session.jsonl), a recorded session, kept true by tests (the protocol's catalog is fx-microprotocol's)
- The terminal UI speaks the same protocol


## Tools the model gets

- Seven sandboxed tools, each run on the host with `unsandboxed: true`, behind y/N (an old `-unsandboxed` name is refused, with a hint naming the call to use):
    - `read-file` --- text, line numbers, paging
    - `read-binary` --- images and PDFs as attachments
    - `write-file` --- create or overwrite, sha-guarded
    - `edit-file` --- exact string replacement, atomic; an `anchor` (`line_start`, `line_end`, `whole_line`) on the call or on one edit pins a change to a line's start, end or whole, and the harness forwards the call's own only when the model set it
    - `run-shell` --- commands in the sandbox
    - `fetch-url` --- web page as markdown
    - `web-search` --- ranked results
- `ask-human` --- the question is the gate
- `ask-yes-no` --- the approval gate with yes, no and cancel; the answer is the choice, with any text after it (item 175819)
- Direct output --- a tool called with `direct_output` shows its output to the human as a card (capped at 32 KiB); the model gets a note, and a copy with its next turn (replaces `output-show`)
- Each slash command, as a tool of its own name (`run-slash-command` is gone, and refused with a hint)
- `run-safe-script` / `run-unsafe-script` / `run-reported-script`; `run-unsafe-script` also runs on the host with `unsandboxed: true`
- `render-web-page` --- a page rendered in headless Chrome; unsandboxed only, y/N on every call (called `browse-website` before 6.7.0 of the shared crates; a call of that name runs as this one)
- `chrome-…` (`chrome-act`, `chrome-close`, `chrome-open`, `chrome-read`, `chrome-screenshot`, `chrome-tabs`) --- drive a real, visible Chrome through the toolbox's broker; offered only where `[toolbox.chrome] enabled = true` is set (the shipped defaults set it); every call asks (what it does, and the host for a navigation or a read), the five-minute pass never covers one and a `5` answer opens none; `r` on a read-only call approves that host's reads, screenshots, tab lists and scrolls until the agent session ends, a new conversation starts or a `chrome-close` succeeds; a screenshot comes back as an attachment; the broker ends with the agent session
- `reminder-set` / `reminder-cancel` --- under FXMacroscope, for an agent with a package: a reminder the harness says to this agent later (once, every interval or on a calendar rule), kept in the package's `reminders.json`, and cancelling or listing them; run by the toolbox; no y/N
- **A reminder that runs a call** --- `reminder-set` also takes a `call` (`run-shell` or a curated script, with its `args`) and a `timeout` (1 to 600 s, default 60) in place of a `prompt`, when the harness offers `reminder-calls` and the toolbox lists it: at each due time the call runs with no model, and the agent is woken only when it fails, times out or prints something; `fx-microharness reminder-run --package P --id X` is the one-shot the macro harness runs for it; an `unsandboxed` call that would ask for approval is run by the agent's session instead
- Curated scripts are tools under their own names
- Script tiers: safe, unsafe and reported; collisions refuse to start
- A reported script runs on the host with no prompt, like a safe one, takes no `unsandboxed`, and every run is recorded in the audit trail
- Each tier's directory has a `.local` sibling for this machine alone
- User scripts run `python3 -I`
- Tool list re-synthesized every turn
- `save_to` --- MCP tools, `fetch-url` and `render-web-page` save a large result to a file (a path ending `/` is a folder), and the model gets a short note back; a server's own `save_to` keeps its meaning


## The three human gates

- Sandbox --- kernel rules
- Approval --- y/N per unsandboxed call
- Review --- git is the rollback


## Sandboxing

- `[toolbox]` rules: ordered, first match wins, deny by default
- Operations `files-*`, `network`, `*`; parameters `path`, `host`, `port`
- Trailing `/` is a directory; `*` any path; `$/` `~/` shorthands, and `$(NAME)/` roots such as `$(microspace-config)/` and `$(user-config)/`
- Per-rule `symlink` and `missing` policies
- Compiles to a macOS seatbelt profile
- Fail closed on compile errors
- Children killed at call end
- Hermetic shell spawn
- Empty chain denies everything
- Denials logged


## Network sandboxing

- Kernel confines to the proxy; proxy enforces host and port
- One kernel hole per allow
- First match wins, deny by default
- Loopback needs exact allows
- DNS-rebinding guard
- Denials name the rule to add
- No allow, no proxy


## Configuration

- Config loads eagerly at startup
- Four tiers: shipped defaults, user local, microspace, microspace local
- Every tier may set every key (API keys excepted)
- Tier 1 ships with each release, checked against the binary's copy
- `--print-defaults`
- Generated config reference
- `--save-emergency` keeps a frozen, known-good copy; `mics-emergency [--prev | --check]` starts it
- `[inference] emergency-provider` and `/emergency-on`, `/emergency-off` switch agents to a second provider while Claude is limited, and back ([emergency-provider.md](emergency-provider.md))
- `/send-command` sends other agents `/provider`, `/model` or `/tier`, under FXMacroscope; each runs it as typed, and a move off a limit's provider lifts the limit ([agent-command.md](agent-command.md))
- Unknown tables refuse startup, with typo hints
- Unknown keys in any known table warn at startup and in `--check`, with typo hints
- A higher tier's file wildcard that shadows the shipped defaults' denies warns at startup and in `--check`
- Microspace `config.local.toml` gitignored
- `$/`, `~/`, `$(NAME)/`, `${NAME}` placeholders
- Microspace root pinned before config parses
- `TMPDIR` must be sandbox-writable (the shipped defaults set it to `$/tmp/`, and `UV_CACHE_DIR` to `$/tmp/uv-cache/`, and allow the common writes: `AGENTS.md`, `rules/`, `skills/` and `transfer/` of the config folder, and `docs/`, `README.md`, `tmp/`, `.gitignore` and `worktrees/` of `$/`, a worktree's own `.microspace/` and `.git` file aside; an anonymous session drops the `$/` ones and uses `$(microspace-config)/tmp/`)
- The instruction and memory files of the macrospace and of the user config are writable by every agent; a link there made on purpose is kept only when its target is declared in `microspace.local.toml`, and a startup line names any whose content (a SHA-256, not the modification time) changed since the microspace last started; agents read the `AGENTS*.md` ones, while memory is still loaded at the microspace level only


## Providers and models

- Providers are config data
- Protocol-neutral reasoning effort
- Any tier may define or pick a provider
- `[inference] allowed-providers` optional, in any tier
- Model tiers ([model-tiers.md](model-tiers.md)): `[inference] tier` is the config's tier, and a `tiers` table under `[inference.providers.<provider>]` maps each tier to one of the provider's models; an agent that pins a tier follows `[inference] provider`, one that pins a provider or a model does not
- The config is read again as each turn begins when a tier file moved, so a changed default provider or tier moves the agents that follow it without a restart
- Resolution: flag > pin > tier 4 > 3 > 2 > 1
- `/provider` lists, switches, pins; `/model` lists the provider's models, switches and pins one (a raw model id works too)
- A `protocol = "claude-code"` provider table runs the claude core: `/provider claude-code-opus` moves the conversation onto it, an API provider moves it back; `allowed-providers` governs it like any other
- Ambiguous fragments switch nothing
- A rebind's provider goes to the model on the session line of the next message; the system prompt stays as it was


## Context management

- Compaction past a token threshold, keeping the last few messages
- Per-provider threshold (`compact-at-tokens` in a provider table), the global one as fallback; follows `/provider`
- Never splits a tool call from its result
- Checked after submission, before the request
- `/context-compact` forces it
- Idle compaction: a conversation left idle at the prompt is compacted shortly before its prompt cache expires (`idle-compact`, `idle-compact-min-tokens`; a provider's `prompt-cache-ttl`)
- Usage limits: a turn a core reports cut by a limit (the subscription's windows, credit, a cap) puts the agent in the limited state (`limited.json`, the `limit` event): harness lines (mail, resume notes, a starter's task) are held and sent after the cut turn's resend once it lifts, a typed line is the probe, idle compaction is off, MICA resends the cut turn itself at the reset plus a minute when no macro harness is attached, and MICA mails one beacon itself, with no model, to the starter or the coordinator; a restart keeps the state, with its Claude account, and sends no second beacon; an empty line resubmits the cut turn when the core has nothing to resend and the account moved (so the macro harness's try releases an agent after a switch, even after a restart)
- Cold resume: before a turn's first request, when the prompt cache has gone cold and the context is large (`cold-resume-min-tokens`), an approval with choices: Send, Compact first, Clear context (in place, a fixed note, no model call), Cancel; a turn the harness started follows `cold-resume-unattended` (`ask`, `compact`, `send`); no pass or setting answers it for a typed line; `cold-check` logs the prediction against the first request; a provider, model or tier switch while the cache is warm and the context large compacts first, on the old settings (`pre-cold-compact`)
- `end-agent`: an agent another agent started ends itself when its work is done (a plain exit after the turn's reply; refused with unread mail, a running shell command, or a restart or deletion pending; never offered to a human's own agent); the end marks the agent `ended` in its `meta.json`, for the macro harness to archive it an hour later, and its next start or turn clears the mark; with `keep: true` (an agent whose item has more rounds to come) it exits the same way but is never marked, so it is never archived, and mail still starts it again
- `set-progress`: an agent shows its own progress beside its name in FXMacroscope and FXIsoscope (`done` of `total` steps and a short `label`, or `clear`); kept in the conversation's `meta.json`, so it spans turns and restarts; a finished bar clears when the turn ends and a day-old one is dropped at a start; sent as the `agent-progress` event; offered to every agent, no approval, runs beside the other calls of a block
- End-of-turn mail check: when a turn ends normally in a microspace with a mailbox, the harness runs `fx-macromail check` itself and, for mail not yet notified this session, starts one more turn naming the ids, with the mail carried in the turn as in the next bullet (`[agent] end-of-turn-mail-check`, default on; never in an anonymous session); low mail (`[low]` in `check`) starts no turn, and rides in with the next turn of any other kind; kept mail (`[kept]`) starts no turn either, and does not ride along with fresh mail
- Mail in the prompt: a nudge that carries `mail_ids` has its mail read by the harness itself (one `fx-macromail read`, 12 KB in all) and shown in the turn as `<macromail>` blocks; a turn that ends normally archives what it carried, except what the agent kept (`mail-in-prompt` in `hello`)
- Urgent mail mid-turn: a macro harness's `urgent-mail` line (text and ids) is added to the next tool result of a running turn (an error result too), shown to the human as a warning notice and logged; one line waits, a second replaces its text and keeps both sets of ids, and a turn's start and end drop it (the nudge carries the unread mail); an older MICA skips the line
- The cache countdown: each prompt request carries when the prompt cache expires (`cache_expires_at`), for the front end to count down
- Mid-run compaction on real usage
- Failed summary never ends the run
- Destructive; undo is a fresh conversation


## Rules, skills and the system prompt

- Rules: markdown from both config dirs, glob-scoped
- Instruction files, memory, unscoped rules and the skills list reach the model as `<instructions>` blocks in the turn context, not in the system prompt ([instructions-pieces.md](instructions-pieces.md))
- A changed instruction or memory file goes as a diff of the copy the agent holds when the core can apply it, and whole after 5 diffs, a big change, a compaction or a clear ([instructions-pieces.md](instructions-pieces.md), "The diff")
- Scoped rules on demand: listed in the turn context, their text attached to the first file-tool result on a matching path since the last compaction
- Up to three AGENTS.md files
- Roles ([roles.md](roles.md)): an agent's role adds each level's `roles/<role>/` files to its prompt (the recipe's `$(role)`), and may set its tier and its `[tools] always` list
- The approval of an unsandboxed call shows, in red, each path argument that reaches its file through a link, as `[symlink: <typed> → <real path>]`, and the five-minute pass never covers such a call; the rooted forms (`$/x`, `$(tmp)/x`) are expanded first; a link owned by root (`/tmp`, `/var` on macOS) and one at or above the conversation's folder, the home folder or the microspace root are not said; a path inside a command string (`run-shell-unsandboxed`) is not looked at, only the arguments that name a path
- **No undeclared link is followed** by the harness's own code (it runs outside the sandbox): only a system link (root's, as macOS's `/tmp`), a link on the way to the microspace, the macrospace or the user config folder, and a link declared under `[toolbox.links]` in your own `microspace.local.toml` (`"PATH" = { target = "TARGET" }`, a trailing `/` for a folder; the table in any other file is warned of and ignored; an entry whose target is the other kind is warned of and ignored)
  - **By its path alone:** `"PATH" = {}` declares a link wherever it leads; it is followed only once the toolbox fences it (lists `path-only-links` and `self-loaded-links`) and FXMacroscope's fenced set names it (handed over at launch, and in each later `harness` line), and one a write allow could cover is warned of at start
  - **Not named yet:** at a file a start needs, it is skipped with a notice, and the start goes on without it
- **The installer's links need no line:** each user config entry it links into `~/.local/share/fx-microskills/current/`, and `current` itself, wherever it leads directly inside `~/.local/share/fx-microskills/`; a toolbox older than fx-microtoolbox 1.143.0 (no `within-links`) is not passed `current`, and start-up says so; a write allow that could cover that folder is named at start, and with such an older toolbox the harness stops following `current` too, until the toolbox is updated or the rule narrowed
  - **Wow's `current`** (`~/.local/share/fx-agents/wow/`) is judged on its own
  - **It needs `installer-links-fenced`** as well as `within-links`: a toolbox with `within-links` and not `installer-links-fenced` follows it unfenced, and start-up says so
  - **A write allow over wow's folder** is warned of with a toolbox that lists `installer-links-fenced`. With one that does not, the harness also stops following wow's `current` alone
- Each path is walked one name at a time with no link followed: the prompt's files, `/file-view` and `/file-edit`, the home landing and `cd`, the packages scan, the transfer folder; a link swapped in after a check is refused, and an undeclared link is skipped with a warning naming the `[toolbox.links]` line to add (a start refuses one at a file it needs: the user's `AGENTS.md`, `rules/`, `skills/` and script folders, the macrospace's `config.toml` and `AGENTS.md`)
- `--check` ends with a `Links:` section: each `[toolbox.links]` line to add for the undeclared links it met, once; before it, an `Unused links:` note names each of the user's target-form entries whose link no longer leads to its target (harmless, and safe to delete; a path in both lists has its line replaced; the exit code is left alone); `symlink = "ok"` on a rule is retired, has no effect, and is warned of with the line to add instead
- A read allow at a link (or under one a write allow lets a command swap) is left out at start unless the link is declared under `[toolbox.links]`; a write allow at a link is kept only when its target is declared with a write allow of your own for exactly that path; a deny at a link (or under one a write allow lets a command swap) denies the link's own place and its target (one startup line names them all)
- A link among the prompt's files (an `AGENTS.md`, a memory file, a rule, a skill, the `rules/` or `skills/` folder itself) is followed only when declared under `[toolbox.links]`, and never into a shipped secret; any other is left out of the prompt and warned of at start-up (the config reference); a prompt file with other hard links (a second name for a file a command may not read) is left out and warned of too
- A declared link whose target is, lies under or holds a secret the shipped file denies (`~/.ssh/`, `~/.config/gh/`, `~/Library/Keychains/`, the `secrets/` folders) refuses the start and is named by `--check`, unless its `[toolbox.links]` entry says `secret = "ok"`; that accepts it for tool reads, never for an include (the config reference)
- Skills ship as a one-line manifest
- Provenance dividers
- The prompt says replies are markdown (GFM): tables and links written as such in chat, tables aligned in files only
- Rebuilt on every resume


## Conversation persistence and lifecycle (an agent's memory)

- Saved atomically after every turn
- One directory per conversation
- `current-convo` pointer
- One live session per conversation, by flock
- Held conversations refuse launch
- Ambiguous addressing lists candidates


## Slash commands

- Tab completion offers the commands, the short forms, and each command's first argument (providers, models, tiers, Claude accounts, agents)
- `/quit` --- end the agent's session (the agent becomes inactive)
- `/context-compact` (`/compact`) --- force compaction
- `/context-clear` (`/clear`) --- empty the agent's context and start it afresh; the history stays in the transcript
- `/agent-new` (`/new`) --- fresh conversation, handed to a new MICA as a switch is; the human's alone
- `/agent [target]` --- switch: the agent is handed to a new MICA (under a container, `switch-requested`; alone, a re-exec onto it), never swapped in place (bare lists, by display name: the agent's name, a file agent's path or its folder's name, never a stamp)
- `/agent-rename <target> <name>` (`/rename`) --- append a slug (a renamed mail recipient stays the recipient: mail names it by its stamp)
- `/agent-delete [target]` (`/delete`) --- move to the Bin, so the Finder can put it back (bare lists; an agent's call may delete only itself); deleting the current one starts a fresh one, or, under FXMacroscope or FXIsoscope, ends the session (and a deleted mail recipient is cleared)
- `/version` --- harness version
- `/provider [name|default]` --- list, or switch and pin (claude-code tables included); `default` removes the provider and model pins, back to the default provider, model and core
- `/model [name|default]` --- list the active provider's models, or switch the model and pin it; `default` removes the model pin
- `/tier [name|default]` --- list the tiers with the active provider's model for each, or pin a tier (it removes a model pin); `default` removes the tier pin
- `fx-microharness --set-default-provider NAME [--macrospace DIR]` sets `[inference] provider` for every agent that follows the global default, or with `--macrospace` a macrospace's own default (`DIR/.macrospace/microspace.local.toml`), and `--unset-default-provider [--macrospace DIR]` removes it; neither needs a microspace; `/default-provider` is gone
- `/claude-account [name]` --- bare, list the Claude accounts with their last usage figures, the active one marked; with a name, switch every agent on Claude Code to it as its next turn begins (the same as `fx-microharness --claude-account NAME`, with the same words when the account is limited)
- `/role [name|default]` --- list the roles, or take one (its prompt, tier and tools; the Claude core starts again with the new prompt); `default` takes it away
- `/remember <text>` --- append to `MEMORY.md`, which the next turn's context carries (with `MEMORY.local.md`, this machine's own)
- `/attachments [drop|shrink|restore <n>]` --- list the attachments in context; stop sending one, fit an image to 2000 px (done on store for a PNG or JPEG), or undo
- `/stay-awake-on`, `/stay-awake-off` --- keep this agent from going to sleep (three blank Enters or a front end's `pause` make it `away`, which the viewers hide), or let it sleep again (no argument): the flag is `stay-awake` in the agent's `meta.json`, sent as `meta-changed`'s `stay_awake`; safe commands, which an agent runs only when the human asks
- `/star-on`, `/star-off` --- star or unstar this agent (no argument): a front end lists a starred agent first in its group; the flag is `starred` in the agent's `meta.json`, and a running agent sends it as `meta-changed` at a start and every change; safe commands, which an agent runs only when the human asks (a fresh agent with no message yet says `[nothing to star yet: send a first message]`)
- `/file-view [--window] <path>` --- show a file of the microspace to the human in a viewer, beside the transcript or (`--window`) in a new FXMacroscope window of its own (under the macro harness only)
- `/file-edit <path>` --- open a text file of the microspace in an editor, for the human (under the macro harness only); a later `edit-file` or `write-file` on it notes that it is open there
- `/agent-restart [--agent AGENT [--force]] [reason]` (`/restart`) --- with `--agent`, restart another agent under FXMacroscope (a child at once, any other after the user's y/N); otherwise end the session after the turn's reply and start it again on the same conversation (to pick up a new release, a changed config or a rebuilt tool); the echo names the version and provider it came back on, and the next turn starts with a note that it restarted and why (when the model asked for it from inside a turn, the agent is also told to carry on: by the harness that relaunches it, else by MICA itself, which starts that turn); a second one within a minute of the last is refused; a safe command
- An agent's home is the folder that owns its package (`<name>.agent/`; the folder above, when the package sits in an `agents/` folder): where each turn ends (the harness takes the agent home as it ends, `[harness] return-home`) and a start or resume begins; `--home DIR` and `start-agent`'s `home` name the home of a new agent, whose package is made in that folder's `agents/`, and `MICA_HOME` holds the home in every command's environment (`docs/agent-home.md`); there is no `/home`
- A new agent is a package, `<name>.agent/` (`new-agent.agent`, then `new-agent-2.agent`, until it is named; one started with `--name` is made under its name; the folder is the agent's name; a package that can't be made fails the start, and `/agent-new`, with the reason) with its conversation git-ignored inside; an old store's agents move into packages at the first start that finds no live session (`docs/agent-loop-design.md`, agent packages)
- The old names (`/switch-agent`, `/open-file-viewer`, `/star`, `/clear-tier` and the rest) still work for one release (docs/slash-commands-design.md)
- Each command is also a tool of the same name, found through `find-tools`: the unsafe ones behind y/N, the safe ones (`/file-view`, `/file-edit`, `/agent-restart`, `/star-*`, `/stay-awake-*`, `/emergency-*`) with no prompt; `/agent-new` and the quit words are the human's alone
- The agent knows its own name: an `[agent: DIRNAME, address CODE/NAME]` line comes with the session line, under every core, and `/agent-rename current <name>` (or `.`) renames the agent that runs the session
- The harness's own lines for a turn (the session line, the time, the editor or file, the working directory, a restart note) go apart from your words: a message's `text` is what you typed and its `context` the lines; the model gets them in a `<turn-context>` block after your text, and a line the harness sent on its own account (a mail nudge, a carry-on) as that block alone, led by `[harness: ...]`, never as your words; an older conversation with the lines inside the text loads and resends as it was
- Every message you send carries the current local date and time, `[now: 2026-11-18 23:41:07+11:00 (Wed)]`, on the line above `[cwd: ...]`, so the AI knows the date and how long a session has run
- The human's focused editor or viewer rides their message (`[editor: $/path, ... selected: «text»]`, `[viewer: $/path]`, `[also open: ...]`, before `[cwd: ...]`), so "this file" and "this text" mean something; selected text over 4 KB is left out, with its line count; the file's revision too, when the editor sends it (`rev 7`); a file session's message with no such context carries `[file: $/path]` instead, so the agent always knows its file
- File agents (a package that names a file beside it, or `--file PATH --view editor|viewer`, under the macro harness): a folder agent with the file in front of it, beside its view --- everything a folder agent has, plus `editor-read`, `editor-edit` (against a revision; a stale edit gets the fresh text) and `editor-select` through an open editor, which `write-file` and `edit-file` on the file go through too (in a viewer, or with no editor open, they write the file as usual, and the editor tools say none is open); and `file-list`, `file-search`, `file-rename`, `file-duplicate`, `file-create`. The conversation's `about` follows the file through renames
- A temp directory per agent (`tmp/<stamp>/`, `$(tmp)/`, `MICA_AGENT_TMP`): made with the conversation, deleted when it is archived or deleted, swept when idle; the microspace's own `tmp/` in `MICA_MICROSPACE_TMP` (`$(microspace-tmp)/`)
- Unique agent ids: a new agent claims its id in `tmp/agent-id-claims/`, so two made in one second never share one; an agent whose id another package has refuses to start, naming both and the fix (`--new-agent-from-copy` on the copy)
- The scratch microspace (`--scratch [NAME]`): an agent that belongs to no project is a new agent in the one scratch microspace, `$(user-state)/scratch/scratch/`, made on first use, with its own config (its tree read-write, the web) and `tmp/`; a NAME names the agent, whose name as typed is kept, and is refused when an agent there has it; folders made by earlier releases are left as they are


## Terminal integration

- OSC 2 tab title from a template
- Activity icons
- Desktop notifications at gates
- OSC 775 announces conversation changes


## Observability

- Session log: event lines in the harness's and each core's own log, with sizes and ids, not contents ([logging.md](logging.md#the-session-logs-events)); the old YAML files are moved to `logs/fx-microharness/session-yaml/` at start and deleted 30 days after their last write ([records-design.md](records-design.md#session-log))
- Usage log: one JSONL row per request
- The harness's log: plain lines in `$(user-state)/logs/fx-microharness/`, each naming the agent, at `--log-level`, else `[harness] log-level`, else info; the core, toolbox and proxy get the level and the agent in `FX_LOG_LEVEL` and `FX_LOG_AGENT` ([logging.md](logging.md))
- Audit log: a `tool-call` entry at the end of every tool call, and an `approval` entry for a gate answered at its own terminal or let through by the five-minute pass, in the tamper-evident hash-chained log under `$(user-state)/audit/`; also what the sandbox refused in a call (`sandbox` `denied`, with `fence` for the audit directory, and the cap as `detail` for a proxy's cap), a read of a host no rule names that `[toolbox] web-reads` let through (`sandbox` `reported`, with `notify` in `notify` mode), a change to the sandbox rules or the web-reads mode since the last start (`config` `rules`, the hash only), the pass an answer opened (`grants`) and an agent deleted or archived (`agent` `deleted`, `agent` `archived`); a tool's result saved to a file (`saved`, its path and size); bulk content in a call's arguments (a file's text, an edit's strings, a script's stdin) is stored as its length only; each entry names the agent as `CODE/NAME`; the approval prompt flags a call that names that log, or a folder above it up to your home, in red
- `fx-microharness --list-agents [--json]` --- list the conversations without a session, for a program to call (`--json`: a JSON array; fields in the functional design, among them `last_human`, when a human last spoke to the conversation: mail, an agent's task and the harness's own notes do not count)
- `fx-microharness --list-tools [--json]` --- list the tools this build ships, without a session or config, for a program to call (fx-microskills' release-gate hint reads it)
  - **The shipped set only:** the builtins, the toolbox's shipped tools, the harness's own and the slash commands' tools, whether or not a session would offer them; never a curated script or an MCP server's tool
  - **`--json`:** a JSON array, sorted by name, of `{name, runs, gate}`
  - **`runs`:** `either` (sandboxed, or on the host with `unsandboxed: true`), `host` or `harness`
  - **`gate`:** `none`; `approve-unsandboxed` (y/N with `unsandboxed: true`, unless a pass is open); `approve` (y/N every call); `approve-or-pass` (y/N unless a pass is open); `approve-or-read-pass` (y/N unless the human's site read pass covers it: `chrome-read`, `chrome-screenshot`, `chrome-tabs`; `chrome-act` is `approve`, though a read pass covers its scroll); `reported` (no prompt, every run audited)
- `fx-microharness --delete-agent TARGET [--json]` --- move one agent to the Bin without a session, for a program to call; `--json` gives the `bin` path (exit codes: 0 deleted, 3 not found, 4 ambiguous, 5 held by an active agent)
- `fx-microharness --archive-agent TARGET [--by WHO] [--json]` --- archive one inactive conversation without a session, marking it `archived` in its `meta.json` and writing an `agent` `archived` audit entry (`by` is `--by`, else the agent whose shell ran it, else `client`; exit codes as `--delete-agent`, and 1 for an I/O failure)
- `fx-microharness --sweep-archive DAYS [--json]` --- delete the archived conversations archived more than `DAYS` days ago, each with an `agent` `deleted` audit entry by `sweep` (exit codes: 0 done, 1 a deletion failed, 2 usage)
- `fx-microharness --rename-agent TARGET NAME` --- rename one inactive conversation without a session, for a program to call (exit codes: 0 renamed, 1 refused, 3 held by an active agent)
- `fx-microharness --new-agent-from-copy PATH` --- make a copied agent package an agent of its own: a new stamp, its `claude-session` and copied lock record gone; prints the new stamp (exit codes: 0 made, 1 refused, 2 usage, 3 held by an active agent)
- Rename a live agent from a front end: the `rename-agent` request (`hello` feature `rename-agent`) renames at the prompt at once, or holds the rename until the prompt mid-turn, and answers `agent-renamed`; the tools' `$MICA_AGENT` follows on the next turn
- Account usage limits saved for every agent: `fx-microharness --usage`, with the extra usage spend after the windows (`extra usage: US$5.41 of US$20.00 this month ...`) when the account's file has it
- `fx-microharness --start-window` opens the next 5-hour window as soon as the last resets (opt-in, `[usage]`)
- Quiet console


## Resilience

- One automatic retry before headers
- Timeouts bound silence, not length
- Streaming only
- One prompt-cache breakpoint per turn


## Attachments pipeline

- PNG, JPEG, GIF, WebP, PDF only
- Results carry names, not bytes
- Sandboxed copy is the only path in


## Architecture and packaging

- One process per trust domain: harness, runner, proxy
- The runner is the sibling binary `fx-microtoolbox`
- A small Cargo workspace: one shared protocol leaf, no cycles
- Mutable parts live outside code
- Native Rust throughout
- cargo-nextest; the release gate runs on the host, `quick` (the packages changed since the last tag, and their dependents) for a daytime release and `full` (the whole suite under coverage) in the end-of-day regression run
