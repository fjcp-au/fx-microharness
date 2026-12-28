# Records design

What the harness keeps: the conversation on disk (an agent's memory), the audit log, the usage log and the session log. The audit entries' code is in [human-control-design.md](human-control-design.md#implementation); the format of `agents/` is `microharness-convos`' (its README).


## Conversation persistence (an agent's memory)

The full conversation is recorded as it happens, under `.microspace/agents/<stamp>[-<slug>]/` in the microspace (one directory per conversation; several conversations, `/agent-new` / `/agent` between them). The record's format is [segment-format.md](../../fx-microprotocol/docs/segment-format.md):

- **Segments.** `segments/` holds append-only JSONL files, one per stretch between compactions: every human message, reply, tool call and result, approval, `$$` run and notice is one entry, appended the moment it happens. A compaction closes the segment and opens the next with the summary; the old segments stay. The summary is recorded as the summary's own markdown: any `<system-reminder>` blocks and Claude Code's "This session is being continued…" lead-in that come before it are left out (blocks inside it are kept).
- **A crash** loses at most the line being written: a torn last line is set aside on the next open, with a notice.
- **`meta.json`** holds the conversation's provider pin, its working directory (`cwd`, relative to the microspace root; absent means the root) and its `last-active` time (RFC 3339 with the local offset, to the second --- written when the conversation is opened, switched to or started, and on every turn); its `last-human` time (same form) says when a human last spoke to it: written when a turn begins from a line with words and no origin, so a typed or spoken prompt counts; a blank or whitespace-only line (a stray Enter, a front end's Pause), mail, an agent's task (`start-agent`), the harness's own notes (a restart, a resume) and an answer to `ask-human` (a tool result, not a turn) do not; absent for a conversation no human has spoken to since this field began; `attachments/` holds the images tools returned.
- **Resuming.** A bare launch resumes the most recently active conversation that no live session holds; each one passed over because it is held gets a notice naming its holder, and when every conversation is held (or there are none) the session starts a new one. A conversation without `last-active` counts as active at its stamp --- never a file's mtime. There is no pointer file.
- **The archive.** `agents/z_archive/` is never listed, picked, switched to or counted: move a conversation there to put it away.
- **Ghosts.** A directory that holds only the claude core's `claude-session` file, beside another of the same stamp, is what a rename of a running agent can leave behind; it is not an agent and is never listed or resolved, and the harness removes it when the old core has closed, and at every start. The data check never lists one (twin or not), and a rename while the core runs creates nothing: a late write to the old name fails instead of making the folder again. One agent that does not read never refuses a microspace: startup and `--export-env` skip it, name it on stderr and leave its files alone (`--check-data` itself still lists a real unreadable agent file, for the installer).
- **`MICA_AGENT`.** (The `[agent: ...]` line of the turn context says the same, without a shell.) Every tool, script and process the session spawns (the toolbox and its children, the one-shot executor, the core) sees the conversation's directory name in `MICA_AGENT`; a switch or rename restarts the toolbox, so its children see the new name. A `run-shell` command sees it in every shell: under a macro harness the shell outlives any one agent, so the harness sets `MICA_AGENT`, `MICA_CONVERSATION`, `MICA_AGENT_TMP` and `MICA_CONVERSATION_TMP` per command, and unsets all four when the session has no agent (an anonymous session gets no tmp names); this needs mitp 5.11.0, the toolbox 1.120.0 and maha 1.121.0 together, and without them a shell has no identity.
- **The agent's temp directory.** Each agent has its own temp directory, `tmp/<stamp>/` in the microspace (`$(tmp)/` names it; the agent also sees its path in `MICA_AGENT_TMP`, beside `MICA_AGENT`). It is named by the stamp alone, so a rename keeps it. It is made when the conversation is created or opened, except in an anonymous session, which writes nothing into its folder. It is deleted when the conversation is archived or deleted. Whatever else is in `tmp/` is not a conversation's: two sweeps, run by maha and not by a session, clear it: a conversation's folder goes when no live session holds the conversation and nothing in it has been touched for a week (a folder whose conversation is gone is treated the same), and any other top-level entry of `tmp/` (the tools' own temp files, since `TMPDIR` is `$/tmp/`) goes when nothing anywhere inside it has been touched for a week, except `tmp/.gitkeep` and `tmp/.gitignore` (`KEEP_IN_TMP` in the store crate), which are never swept; build caches are swept like anything else, and one in use is spared by the newest modification time inside it (if you care about it, don't put it in `tmp/`). Either sweep can be run dry, to log what it would remove. The microspace's own write rules for `$/tmp/` cover the folders.
- **The shared temp area: `MICA_MICROSPACE_TMP`.**
  - The microspace's own `tmp/`, which `$(microspace-tmp)/` names whatever the agent's own temp folder is (mitp 7.0.0).
  - Every tool and shell the session spawns sees its path, beside `MICA_AGENT_TMP`.
- **A new agent's id is claimed** (`store/claim.rs`; fx-agents-arch `docs/2026-11-29-agents-without-stamps-design.md`):
  - The id comes from the clock, and steps a second past any id a package has (archived ones too), or an old agent has.
  - The creator then claims it: `tmp/agent-id-claims/<id>`, made with create-new, so two creators in one second never share an id.
  - A lost claim steps a second; after 5 seconds creation fails, naming the microspace.
  - Before claiming, claims older than 10 minutes are swept; a fresh one never is.
  - A `tmp` that is a link is left alone: the scan alone decides.
- **An agent whose id another package has refuses to start:** at launch, on a resume by name, and on a switch; both packages are named.
  - Every copy refuses: there is no tie-break.
  - A target that names only copies (by name, slug, time, stamp or folder) gets this refusal, not "no agent matching" (`conversation::find_to_start`).
  - The id compared is the scan's, so an adopted package with no `agent.json` counts.
  - A bare launch never picks a copy: copies are left out of what it chooses from.
  - An archived package doesn't count.
- **The agent's own package: `MICA_MICROAGENT_CONFIG`.**
  - A package agent's tools see its package folder (`<name>.agent/`) in `MICA_MICROAGENT_CONFIG`, beside `MICA_AGENT` (`conversation::env_vars`; mitp 7.0.0's `Roots` reads it for `$(microagent-config)/`)
  - An old-store agent and an anonymous session have none
  - Tools read the package but never write it: the sandbox's built-in rules refuse every write at or inside a `*.agent` folder ([sandbox-design.md](sandbox-design.md))
- **An unreadable conversation** (no `segments/`, or a damaged segment) is refused with a notice saying why: at launch the session starts a new conversation instead, and a switch is refused, staying where it was. Bare `/agent` marks it `(unreadable)`.
- **A switch** hands the agent to a new MICA, whose start replays it under the usual caps. A client can also ask for a replay at any time (`replay`, for a watcher that attaches late), or for older entries as it scrolls (`replay-more`); and the human's submission, a `$$` transcript and a retract come back as live `entry` events (docs/protocol.md). Every command that takes a conversation target resolves it the same way: the full directory name (paste the whole ID, with or without the slug tail), a leading part of the stamp (`2026-01-03` or `2026-01-03-140509`), the full stamp, a unique six-digit time (`140509`) or a unique slug (`locking`) --- ambiguous and unmatched arguments list the candidates instead of guessing, so duplicated times and unnamed conversations stay addressable.

One conversation per live session: each session takes an advisory `flock` on its conversation's `mica.lock` file (inside the conversation directory, a small JSON record of the holder's pid and start time for the in-use message) and keeps it for the process lifetime, so two agents in one microspace can never interleave saves into the same conversation --- the second launch is told who holds it (a launch's refusals --- in use, a copy, no match, ambiguous, no new package --- go to stderr, so the hub's crash line and a `start-agent` refusal carry the reason; `/agent` keeps its notices), every conversation is listed with held ones marked `[in use]`, and the exact `microscope <name>` command line to resolve the choice is printed before the process exits: the two agents sort themselves out with explicit targets, not a startup prompt. The kernel drops the lock when the holder dies --- crash, SIGKILL, closed terminal --- so no stale lock ever blocks a relaunch. `/agent` into a held conversation is refused with the holder named; `/agent-rename` and `/agent-delete` of a held one too (renaming or deleting your own is fine); `/agent-new` and `/agent-delete` of the current one release and move on. `CONVO` (the first positional argument, like `/agent`'s target) opens a named conversation at launch --- by full name, stamp prefix, slug or unique time --- and `microscope -` starts a fresh one; opening a named conversation marks it active, so the next bare launch resumes it (unless another session holds it by then).

**Telling a conversation is in use, for readers that never take the flock** (a viewer such as fx-macroscope must not, even for an instant: a launch at that moment would see the conversation held and pass it over). The contract is `mica.lock`'s payload:

- **The payload** is one line of JSON: `{"format":"mica-conversation-lock","version":1,"pid":12345,"started":"2026-11-06 13:01:07+11:00"}`. Rely on `format`, `version` and `pid`; `started` (local time with its offset, to the second) is display text.
- **In use:** the payload is non-empty, its `format` is `mica-conversation-lock`, and its `pid` is alive (`kill(pid, 0)`).
- **Not in use:** the file is absent or empty, or the pid is dead. A session writes the payload just after taking the flock (so a starting session may look free for an instant), and empties it, still holding the flock, before letting go: on a switch, a new conversation, a delete and a clean quit.
- **The one false positive:** a session that crashed leaves its payload, and the kernel may give its pid to a new process. MICA clears such a payload itself whenever it finds the flock free and the pid gone or not a MICA: at every launch and with every bare conversation listing (see "Stale lock records" below).
- **Anything else** (a non-JSON or other-format payload) counts as unknown: the holder is named as `holder unknown`.

**Stale lock records:** the kernel drops a dead session's flock, so a crash never blocks a resume or a switch --- what it leaves is the payload, which flock-free readers may take for "in use" (the false positive above). There is no `/unlock` (gone in 3.49.0): the harness clears what it can by itself, touching nothing but `mica.lock`.

- **A stale record** (the flock free, the payload left behind: its pid gone, or reused by another program): at every launch and every bare conversation listing it probes each conversation's flock, and a free one whose record names a pid that is gone or not a MICA has its record emptied there and then (logged to the session log as `lock-record-cleared`, with the conversation and the holder it named). A record naming a live MICA is left, and a held flock is never touched. Taking a lock retries briefly (a few tries, 20 ms apart), so another session's probe never makes a conversation look held.
- **Held by a live MICA session:** a launch or switch is refused, naming the pid, the program and when it started; quitting that session frees it.
- **Held, but not by the session its record names** (the pid gone, or not a MICA): refused; a process still has the file open and locked, and the message gives the `lsof` command that names it.
- **No `--force`:** a live flock cannot be taken over safely --- removing the file under its holder would split the lock (the holder keeps a flock on the unlinked file, a new session takes one on a new file, and both write the conversation), so the only way to free a live lock is to end its holder.
- **The in-use message** of a refused launch, switch, rename or delete adds the `lsof` command when the lock record does not name an active MICA agent.


## Audit log

Every action an agent takes leaves one line in a tamper-evident log at `$(user-state)/audit/YYYY-MM-DD.jsonl`, so you can see what agents did. Each line carries the hash of the line before it, so an edit shows; the format, the chain and the other writers (the toolbox's script runs, the macro harness's approvals, agent lifecycle and mail) are fx-microprotocol's `docs/audit-log.md`. What this program writes:

- **`tool-call`:** at the end of every tool call, from the one place both cores' calls end. It names the `tool`, its `call_id`, its `args` (what identifies the action, as given: the `command`, paths, a URL, a query, names, a request or task; the bulk content a call carries --- a file's `content`, an edit's strings, a script's `stdin`, the text typed into a page, a `body`, and any other string over 1 KB that is not one of the identifying fields --- is stored as `{"redacted": true, "len": N}`, N in bytes, because an entry can never be rewritten and a secret must not end up in it; the whole entry is cut to the 16 KB cap, `"truncated": true` when it was), `sandboxed` (false for a call with `unsandboxed: true`, one that always runs unsandboxed, or a tool moved into the toolbox, which only asks the harness: `dispatch::Normal::sandboxed`), the `outcome` (`ok`, `error`, `declined` for a call you refused, a moved tool's `error: user declined ...` included (`tools::is_declined`), `interrupted` for a ^C or a hang-up), `duration_ms` (wall time, the Mac's sleep included, marked by `clock` `"wall"`; an older entry has no `clock` and leaves sleep out), for `run-shell`, sandboxed or not, the `exit_code` read from the result's `exit code:` row, and a `category` (`commit`, `push`, `release`, `install`, `agent-start`, `mail-send`) where there is one, and `saved` (`path` and `bytes`) when a tool's result went to a file through `save_to` (an MCP tool, `fetch-url`, `render-web-page` or `chrome-read`), never its content, and `direct: true` when the call ran with `direct_output` (left out otherwise), and for a call to a slash command's tool, `gate` (`asked` or `allowed`) with `gate_source` (the file whose `[tools]` list set the gate, or `default` for the gate in code). Results are never stored: `conversation` and `call_id` find the call in its transcript
- **`sandbox` `denied`:** what the sandbox refused, written when the tool call it belongs to ends, one entry for each op and target with how many times (`count`) and the call's `call_id`, which a view joins on. A network denial comes from the session proxy's report (`target_host`, `target_port`, `unsandboxed`, and the cap as `detail` when a proxy's cap refused it: `read-cap`, `read-cap-again` or `send-cap`); a file denial from the toolbox's reply, whose `sandbox_denials` lists the kernel's lines (`detail`, cut to 240 characters). `fence` is written, as true, when the denial line or the call's command or path names the audit directory: that one is an alert (a call that names the log fences all its denials, an over-alert being the safe way to fail; a plain `run-shell` under the folder terminal does not yet report its denials, so it is not fenced). Denials a quit or a restart cuts short are written as the session ends. A denial with no call (a core's own traffic) is written at once, with no `call_id`
- **`sandbox` `reported`:** a read of a host no rule names, which `[toolbox] web-reads` let through ([sandbox-design.md](sandbox-design.md#network-semantics)): written as a network denial is, with the same fields, and `notify: true` in `notify` mode
- **`config` `rules`:** at a session's start, when the effective `[toolbox]` rules differ from the last start in this microspace: the `sha` of the merged rules (with the web-reads mode when it is not `block`), the `previous` one, the config `files` that hold rules, and the mode the session runs as `web_reads` (with the configured one as `web_reads_configured` when a proxy too old to report made it fall back to `block`). The chain holds the hash, never the rules; the last hash of each microspace is in `$(user-state)/microharness/rules-seen.json`
- **`agent` `deleted`:** `/agent-delete` and `--delete-agent` write it, as the agent deleted (its address and conversation), with `by` and `segments`, the segment files that went. `by` is the human's marker for the slash command typed at a prompt, the agent's address when an agent ran it through a tool call, and for the one-shot the agent whose shell it was run from, else `client`: it never claims more than the code knows, and it is self-reported (an agent that runs the one-shot unsandboxed could change `MICA_AGENT`; the approved command is in the `tool-call` entry).
- **`agent` `archived`:** `--archive-agent` writes it, as the agent archived, with `by`: `--by WHO` when given (the macro harness passes the human's marker for its menu and `auto` for its timer), else as for `--delete-agent`, the agent whose shell ran it, else `client`. `--sweep-archive` deletes archived agents and writes an `agent` `deleted` entry for each, with `by` `sweep`
- **`approval`:** the answer to an unsandboxed gate (`subject` is the tool's name, `answer` is `approved` or `declined`, `via`, and the `call_id`; `grants` is `five-minutes` for the `5` answer and `read-pass` for a Chrome `r`, with `pass_host` the host the read pass covers). Written here when no macro harness hosts this agent, `via` `terminal`; and for a call the five-minute pass let through unasked, `via` `pass`, harness or none, because no client saw it. Under a harness (it announces itself with its `harness` line) the harness writes the answers a client gave, so this program never writes one twice. The `approve` request this program sends the client carries the call's `call_id` (left out when there is none), which the harness copies onto its `approval` entry, so a view joins an approval to its `tool-call` exactly instead of by the next call of the same tool
- **Who:** every entry names the agent as `CODE/NAME` (the microspace's `[mail] address`, and the name macromail knows the agent by: the slug of the `name` in the conversation's `meta.json`, which the macro harness writes for an agent it starts, else the slug in the conversation's folder name; `miha/engineer`; the address alone for a conversation with neither, none without mail), the conversation (its folder's name, a stamp, the key to its transcript) and the microspace
- **Best effort:** a failure to write goes to stderr and the session log and never breaks a call. The log is off in a process that has not started a session, so a test never writes the real one
- **The Chrome read pass:** granting it is an `approval` with `grants` `read-pass`; each read-only call it lets through is a `tool-call`
- **At the gate:** an unsandboxed approval whose text (the one-line subject, or the full arguments `show` prints) names the audit directory under `$(user-state)`, as `$(user-state)/audit`, `~/.local/state/fx-agents/audit`, `$HOME/...` or the absolute path, or names the whole user-state directory or any folder above it up to, not including, your home (`~/.local/state`, `~/.local`), is flagged first with a red `[touches the audit log: ...]` line. It only shows the call up: you still decide, and the log's chain and the off-machine anchor are what show a change after the fact. It reads the text, so it does not see:
  - a path written with `..`, or reached through a symlink
  - a glob (`~/.local/st*/fx-*/aud*`)
  - a variable other than `$HOME` (`$XDG_STATE_HOME`, or one the call sets itself)
  - a relative path, after a `cd` into the folder (in the same call or an earlier one)


## Usage log

Every model request appends one JSONL row to `$(user-state)/usage-log.jsonl`: tokens (prompt, cached, completion, reasoning), latency, TTFT, provider, model, session and `error` --- your own per-request ledger, aggregated however you like. A failed request (timeout, connection error, HTTP error, a stream that breaks) logs a row too, with no token counts and `error` holding the message; `error` is null on success.

- **Who and why:** each row also names the `agent` (as the turn's `[agent: ...]` line does), the `trigger` that started the turn (`human`, or the line's origin: `mail`, `agent`, `schedule`, `harness`) and the `cache_ttl` written (`5m` or `1h`); the core writes them, from `CoreConfig.agent`, `Submit.origin` and its provider
- **Compactions:** the summarising request's usage is in its row, in the harness's `compacted` session-log entry and in the segment's `compaction` entry (`usage`: `input`, `cache_read`, `cache_created`, `output`, `reasoning`, `latency_ms`), when the core reports it
- **The agent name** is sent when the core starts, so a rename shows from the next start

A request that gets no response within 120 s of silence (or fails to connect within 10 s) is resent once automatically, with a `[no response from the model ... --- retrying]` notice; the abandoned attempt logs a row with `error` starting `retried:`. Failures after the response began (HTTP errors, a stream that breaks mid-reply) are not resent automatically --- the message is kept and a bare Enter resends it (see error handling above).


## Session log

- **What it is:** the machinery the console doesn't show, an event a line: tool calls and results, human input and decisions, compactions, limits, the core's stderr
- **Where:** lines of the harness's own log, `$(user-state)/logs/fx-microharness/current.log`; no YAML file is written now
- **Sizes, not contents:** the conversation keeps what was said; the log keeps sizes and ids
- **The levels and the fields:** [logging.md](logging.md#the-session-logs-events)
- **Best effort:** a failed write never breaks the session
- **The old YAML files** (`old_session_yaml.rs`), tidied at every real start:
  - where it looks: the top level of `$(user-state)/` only; a folder or a link there is never entered or touched
  - what moves: a `*.yaml` starting with the old header (`format: mica-session-log`) or, from before that header, with a `log-entry:` document; a `*.unversioned.yaml`; and `session-log.yaml`
  - where to: `logs/fx-microharness/session-yaml/`, by rename, so each keeps its modification time
  - what waits: a file written in the last 10 minutes (an older harness may still write it), and a name already moved; a later start tries again
  - what goes: a moved file last written over 30 days ago, then the folder once it is empty
  - a failure is a `session-yaml-failed` warning line; what was done is one `session-yaml` info line with the counts

### How long a start took

A start logs how long each of its phases took, to give numbers when a start is slow (backlog 115859: a security product that checks each program launched may be the cause).

- **The code:** `start_phases.rs`
- **The entries:** one `start-phase` entry per phase, in order, each with `phase`, `ms` (the phase's own time) and `total-ms` (the time since the process began)
- **The phases:**
  - `data-check`
  - `config`
  - `proxy-launch`
  - `toolbox-features` (`fx-microtoolbox --features`)
  - `gitignore`: the first start-up notices, and the gitignore repair (`git check-ignore`)
  - `warnings`
  - `proxy`: waiting for the proxy
  - `conversation`
  - `system-prompt`
  - `replay`
  - `core-spawn`
  - `first-prompt`
- **When they are written:** all together, at the first prompt
  - the agent's log is chosen partway through the start, so the phases wait until then
  - a start that fails earlier logs none
- **Only a real start logs them:** a restart counts, since it is a new process; an in-process test never logs them
