# Slash commands and agents design

The slash commands (starring, staying awake, resuming after a cut-off turn), and managing agents: viewers and editors, deleting, renaming and listing them, the agent store, anonymous and scratch microspaces, and the launch flags. The agent loop they act on is [agent-loop-design.md](agent-loop-design.md); the format of `agents/` on disk is [records-design.md](records-design.md).


## Slash commands

| Command                                             | Action                                                                                                                                                                                                                                                                                                                                              |
| --------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `/quit`                                             | End the agent's session, making it inactive (also `/exit`, `/bye`, `/goodbye`; any unambiguous prefix works: `/q`; the bare words `quit`/`exit` do the same)                                                                                                                                                                                        |
| `/emergency-on [NAME\|CODE/NAME\|all]`              | Switch this agent (or the named ones) to the emergency provider; `/emergency-off` returns them (docs/emergency-provider.md)                                                                                                                                                                                                                         |
| `/send-command AGENT... provider\|model\|tier NAME` | Send other agents `/provider NAME`, `/model NAME` or `/tier NAME`, under FXMacroscope; each runs it at its next prompt, as typed (docs/agent-command.md)                                                                                                                                                                                            |
| `/context-compact`                                  | Force a compaction of the agent's conversation now (`/compact` for short)                                                                                                                                                                                                                                                                           |
| `/context-clear`                                    | Empty this agent's context and start it afresh, as the cold-resume gate's Clear does; the history stays in the transcript (`/clear` for short)                                                                                                                                                                                                      |
| `/agent-new`                                        | Start a new agent (a fresh conversation file) and switch to it, on the current provider (`/new` for short; the human's alone); a switch hands the agent to a new MICA (docs/protocol.md, `switch-requested`)                                                                                                                                        |
| `/agent [target]`                                   | Switch to an existing agent (by its conversation's full name, stamp prefix, exact slug or unique time; bare lists them), handed to a new MICA, never swapped in place; typed, `/agents` keeps its verbs `new`, `switch`, `rename`, `delete`                                                                                                         |
| `/agent-rename`                                     | Append a slug to an agent's conversation stamp, so it is addressable by name (names are unique); the name as typed is kept in its meta, capitals and punctuation too (`/rename` for short)                                                                                                                                                          |
| `/agent-delete`                                     | Delete an agent, with its conversation (deleting the current one starts a new agent; under FXMacroscope or FXIsoscope it ends the session) --- see "Deleting a conversation" below (`/delete` for short)                                                                                                                                            |
| `/version`                                          | Print the running harness version                                                                                                                                                                                                                                                                                                                   |
| `/provider [name\|default]`                         | List the providers (bare), or switch this conversation to one and pin it there; a claude-code table moves it onto the claude core, an API provider back onto the micro core; `default` removes the provider and model pins                                                                                                                          |
| `/tier [name\|default]`                             | List the tiers with the active provider's model for each (bare), or pin a tier to this conversation (it removes a model pin); `default` removes the tier pin                                                                                                                                                                                        |
| `/claude-account [name]`                            | List the Claude accounts with their usage and the active one (bare), or make one active: every agent on Claude Code moves to it at its next turn (`fx-microharness --claude-account NAME`'s words, a limited account's included)                                                                                                                    |
| `/model [name\|default]`                            | List the active provider's models (bare), or switch to one --- a name, a fragment or a raw model id --- and pin it to this conversation; `default` removes the model pin                                                                                                                                                                            |
| `/role [name\|default]`                             | List the roles there are and this agent's (bare), or take a role: its prompt files, tier and tools apply, and the Claude core starts again with the new prompt; `default` takes the role away ([roles.md](roles.md))                                                                                                                                |
| `/remember <text>`                                  | Append one bullet to the microspace dotdir's `MEMORY.md` --- the project's standing notes, loaded into the system prompt of later sessions (see memory, above)                                                                                                                                                                                      |
| `/attachments [verb <n>]`                           | List the attachments in the conversation's context, numbered (bare); `drop <n>` stops sending one, `shrink <n>` fits an image to 2000 px, `restore <n>` undoes either --- see "Attachments" below                                                                                                                                                   |
| `/file-view [--window] <path>`                      | Show a file of the microspace to the human in a viewer, or in a new window of its own --- see "Viewers and editors" below                                                                                                                                                                                                                           |
| `/file-edit <path>`                                 | Open a text file of the microspace in an editor, for the human --- see "Viewers and editors" below                                                                                                                                                                                                                                                  |
| `/stay-awake-on`, `/stay-awake-off`                 | Keep this agent from going to sleep, or let it sleep again (no argument): `stay-awake` in its `meta.json` --- see "Staying awake" below                                                                                                                                                                                                             |
| `/star-on`, `/star-off`                             | Star or unstar this agent (no argument): `starred` in its `meta.json`, which a front end reads to list a starred agent first in its group --- see "Starring" below                                                                                                                                                                                  |
| `/agent-restart [reason]`                           | End the session after the turn's reply and start it again on the same agent (`/restart` for short) --- see "Restarting" below                                                                                                                                                                                                                       |
| `/mcp-login NAME`, `/mcp-logout NAME`               | Sign in to, or out of, an MCP server marked `auth = "oauth"`, through FXMacroscope, which asks the user to confirm a sign-in on the Mac; human-only (no tool), and refused outside FXMacroscope --- see docs/mcp-design.md, "OAuth sign-in"                                                                                                            |
| `/red-alert [TOPIC\|status\|off]` (see below)       | the user's Red Alert: a bare command or a topic declares, `status` says whether one is on, `off` ends it; writes or deletes `~/.local/state/fx-agents/red-alert.toml` (topic, start, who; path from the password database); human-only (no tool); while it is on, urgent mail has no cap --- see 142614                                                |
| `/microspace-list` and the rest                     | FXMacroscope's own commands, sent to the macro harness: `/microspace-list`, `/microspace-new`, `/agent-sleep`, `/agent-sleep-idle`, `/agent-wake`, `/agent-archive`, `/mail-recipient`, `/agent-relink`, `/mail-deliver`, `/mail-mover-restart`, `/resume-start`; each needs FXMacroscope --- see docs/tools-design.md, "The macro harness's tools" |

**`/red-alert`'s other names** (093434):

- **Names:** `/redalert`, `/stop-everything`, `/stopeverything`, `/big-red-button` and `/bigredbutton`, each by its shortest prefix (`/red`, `/sto`, `/bi`)
- **Taken first:** the user's own line (no origin, no reminder, not a sent command) in any form goes through mitp's `parse_line` before the commands resolve; under a hub the hub takes it first
- **The agent's tool:** `declare-red-alert`, which only declares and is refused unless the user's words reached the turn
- **Human-only:** every name stays in `HUMAN_ONLY`

**Old names** (`events::ALIASES`, `events::DEFAULTING`):

- **For one release:** `/switch-agent`, `/new-agent`, `/rename-agent`, `/delete-agent`, `/compact-agent`, `/open-file-viewer`, `/open-file-editor`, `/star`, `/unstar`, `/stay-awake`, `/allow-sleep` and the `-convo` names still run their new command
- **`/clear-model`, `/clear-provider` and `/clear-tier`** run as `/model default`, `/provider default` and `/tier default`, for one release
- **For good:** the short forms `/new`, `/rename`, `/delete`, `/restart`, `/compact`, `/clear`, and the one-letter forms (`/s` and `/d` the agent commands, `/n` `/agent-new`, `/m` `/model`, `/st` `/star-on`)
- **Tab completion** offers the commands, then the short forms (`events::SHORT_FORMS`); never an old name or a one-letter form
- **First arguments** are completed too: the `hello` carries each command's values as MICA knows them then (`ui/slash_completions.rs`; [protocol.md](protocol.md), "`hello`")
- **Gone:** `/unlock` (the harness clears a stale lock record itself) and `/default-provider` (refused with a pointer to `--set-default-provider`)

**A target** (`/agent`, `/agent-rename`, `/agent-delete`) names one agent:

- **Its id:** the full directory name, or a package's path from the microspace root (`b/engineer.agent`)
- **Its name:** a unique slug, a leading part of the stamp, or a unique six-digit time
- **A file agent's file:** as a path, relative to the microspace root (`notes.md`, `$/notes.md`, `./notes.md`) or absolute
- **A package's folder name** (`new-agent`: the folder is the name), tried only when nothing else matches
- **`.` or `current`** (in any case): the agent running the session, so an agent can rename itself with `/agent-rename current <name>`; an agent whose slug is `current` is named by its directory name

**What the user sees is the display name, never the stamp:** in the listings, the not-found and ambiguity errors, the in-use and approval messages, the `[new agent: ...]`, `[renamed to ...]` and `[deleted ...]` notes, and the divider.

- **The display name** is the agent's name, else a file agent's path, else its package's folder name (`new-agent`, `new-agent-2`); an old agent without a package shows its six-digit time
- **Each one resolves back to its agent:** a name two agents share falls back to the folder name, then to the id
- **Agents still see the id** (`MICA_AGENT`, the `[agent: ...]` line), and so do programs (`--list-agents`, `--rename-agent`, `--delete-agent`)

**Slash commands as tools:** each command is also a tool of the same name (`agent-rename`, `file-view`), deferred behind `find-tools`; the old `run-slash-command` is refused, with a hint naming that tool (docs/tools-design.md).

- **An unsafe command** needs the human's y/N, every call, a live five-minute pass included. Every command is unsafe but the ones named next
- **A safe command** runs with no prompt. The safe ones are `/file-view` and `/file-edit` (each opens a file for the human, gives no model anything, and changes nothing), `/agent-restart` (it changes no file and runs when the turn ends), `/context-clear` and `/context-compact` on the agent itself (each runs when the turn ends; the history stays in the transcript), `/role` (the agent's own prompt and tier; a new role runs when the turn ends), `/tier` and `/model` (each stays on the agent's own provider), `/emergency-off` (leaving the paid provider costs nothing; `/emergency-on` asks, so the harness keeps the user's "only on my word": docs/emergency-provider.md), `/microspace-list`, `/agent-sleep`, `/agent-sleep-idle`, `/agent-wake`, `/agent-archive` and `/mail-deliver` (the macro harness's commands that list, pause, wake, archive or deliver; the harness checks each), and `/star-on`, `/star-off`, `/stay-awake-on` and `/stay-awake-off` (each sets one flag in the agent's own `meta.json` that only a front end reads: its navigation column, or whether it hides the agent while asleep). A human stars an agent by asking it to, so the tool's description tells the model to call them only when the human asks, never unprompted: a star reorders the human's navigation column
- **The human's own commands** (`events::HUMAN_ONLY`) are refused to an agent, by name or alias, with no prompt: `/agent-new` (it starts another agent in this window) and the quit synonyms (the session cannot end mid-tool-call)
- **An agent may delete only itself:** `agent-delete` with another agent's name is refused
- **The class in code is the default** (`slash_tools::TOOLS`), a property of each command whatever its arguments
- **The human may change it** with the `[tools] ask` and `allow` lists, counted only in the guarded `microspace.local.toml` files, which no agent can write ([config-design.md](config-design.md#slash-command-gates)); read once at the start
- **`/send-command`** asks when the command it sends does (`provider` by default; `tier` and `model` not)
- The tools' descriptions say which ask, as set at the start, so a model knows which calls don't interrupt the human
- Typed by the human, a command runs the same either way
- **A command another agent sent** (`/send-command`) runs as typed, so with no y/N: the asker's y/N covered it (docs/agent-command.md)

**Restarting** (`/agent-restart [reason]`): the session ends cleanly and starts again on the same conversation, to pick up a new release, a changed config or a rebuilt tool.

- **When:** after the turn's reply is written, never mid-tool-call: an agent's call queues like a switch and runs as the turn ends
- **Under a macro harness** whose `harness` line offers `restart-requested`: MICA saves the conversation, releases its lock, sends [`restart-requested`](protocol.md#restart-requested) (with the reason, if given) as its last event and exits 0; the harness relaunches the session on the same conversation
- **Anywhere else** (a terminal, microscope, a direct JSONL client, a harness that doesn't offer it): MICA re-executes itself with its launch arguments, less `--scratch`, `--cwd` and the flags that start an agent for another (a scratch microspace is made once; the conversation keeps its working directory, its pins and its starter), on the same conversation
- **After it:** the human sees an echo naming the version and provider it came back on, and the reason; the next turn carries a note to the model that the harness restarted, and why
- **Mid-turn:** an `/agent-restart` the model asks for through a tool call (after installing a release, say) is a restart in the middle of its turn. The harness's `restart-requested` says so (`mid_turn`), and the agent is told to carry on: by a harness that relaunches it, or, where MICA re-executes itself, by MICA, which starts the next turn itself with a line marked as the harness's (`origin` `harness`), once, and the `[restart: ...]` note says it was working
- **Guard:** a second `/agent-restart` within a minute of the last is refused, a mid-turn one too, so an agent that restarts at the top of every turn does not loop
- **Another agent** (051354; `/agent-restart --agent CODE/NAME [--force] [reason]`, and the tool's `agent`, `force` and `reason` fields): a line `restart-agent` to the macro harness (feature `line-restart-agent`; without it the command says it needs FXMacroscope), which decides. An agent the caller started restarts at once (refused while its shells run commands, unless `--force`). Any other answers `needs: approval`, and the tool then asks the user's y/N (naming the commands a yes stops), and sends the line again with `approved: true`; a no sends nothing more. the user's own typed command counts as his yes. Only that y/N, or his typed command, sets `approved`: the tool has no such field and a model's is dropped. It runs now, not at the turn's end, and a restart of the caller itself through it is refused by the harness (leave `--agent` out).
- **State:** `restart.json` in the conversation's directory holds the time and reason, and whether the echo and the note were given


### Starring

A star marks an agent a front end lists first in its group (FXMacroscope's navigation column and FXIsoscope's macrospace screen). By the UI principles it is set by asking the agent, not from a menu: `/star-on` and `/star-off` act on the agent that runs them, take no argument and say so (`[starred]`, `[unstarred]`, `[already starred]`, `[already not starred]`), so a human asks an agent to star itself, and the agent runs them with no prompt (safe commands), only when asked. A fresh terminal agent, whose folder is made with its first message, answers `[nothing to star yet: send a first message]` and writes nothing. `/st` is `/star-on`, and `/s` stays `/agent`. The star is `"starred": true` in the agent's `meta.json`, and an unstarred agent has no key; a reader treats anything but a true boolean as not starred. It survives every other write to the file, a rename and a restart. A front end reads it from `meta.json`, or from `--list-agents --json`, whose item has `starred` only while the agent is starred. A running agent also sends the `meta-changed` event (docs/protocol.md), the whole meta with `starred` false when it is not, at every session start and switch and on every `/star-on` or `/star-off` that changes it, so a harness sorts a live agent's row at once.


### Staying awake

An agent that three blank Enters (or a front end's `pause`) has put to sleep (`title` `away`; maha's `list-agents` says `asleep`) is hidden by the viewers' "Put Idle Agents to Sleep". A message or a typed line wakes it. Staying awake keeps one agent out of that: it stops nothing and starts nothing, it only keeps the agent from going `away`.

- **`/stay-awake-on` and `/stay-awake-off`** act on the agent that runs them, take no argument and say so (`[staying awake]`, `[allowed to sleep]`, `[already staying awake]`, `[already allowed to sleep]`); a fresh terminal agent with no folder yet answers `[nothing to set yet: send a first message]`. They are safe commands, which the agent runs only when the human asks. (`/st` stays `/star-on`)
- **The flag** is `"stay-awake": true` in the agent's `meta.json`, and an agent that may sleep has no key; anything but a JSON `true` reads as not set. It survives every other write to the file, a rename and a restart
- **While set,** `pause` and blank Enters leave the agent awake; the third blank Enter prints `[stays awake: /stay-awake-off to let it sleep]` and the count starts again. Typing the command to an agent that is asleep wakes it, as any line does
- **The front ends** read it from `meta.json`, or from the `meta-changed` event, which carries `starred` and `stay_awake` (docs/protocol.md); `hello.features` names `stay-awake`


### Resuming after a cut-off turn

- **When:** a turn is cut off when MICA's input closes or it is stopped mid-turn (a relaunch, a crash, a kill), leaving tool calls with no result, or a turn with no final reply
- **At load, and at a clean shutdown:** each unanswered tool call is closed with a failed `tool_result`, "interrupted, effect unknown: check before repeating", then a `[cut off: ...]` notice is recorded
- **A call waiting for approval:** its result is `[interrupted: this call was waiting for approval and never ran.]`; no approval is carried across a relaunch
- **The next turn:** carries a `[resumed: ...]` line in its turn context (never in the human's message), telling the agent what was cut off, so it checks before repeating anything; the line ends by naming the `after-a-cut-off-turn` skill (fx-microskills, 1.28.0 or later), which says how to check a commit, a push or a mail before repeating it (the system prompt no longer says it)
- **Launching a resume:** a harness (maha) starts it by sending the first `line` with origin `harness`; MICA needs no flag and the wire is unchanged
- **Never re-run:** MICA never runs a call again on its own
- **A turn that ended** is not treated as cut off: a final reply, or a turn that said why it stopped (`[interrupted]` after ^C, a usage or rate limit, an API error, a core's failure notice, a withdrawn message); an informational notice after an open call (a retry, a login refresh, a rate-limit warning) does not end it, so a turn cut after one is still cut off; later `session` entries from relaunches do not change that. At load, a turn is cut only when nothing but `session`, `shell`, `approval` and `compaction` entries follow its last entry that matters
- **An `/agent-restart`:** the restart note speaks for the turn, so no `[cut off]` notice or `[resumed: ...]` line is added beside it (a call still unanswered is closed all the same)
- **A segment with no `user` entry** (a compaction mid-turn starts one) is read whole, so its unanswered calls are closed too
- **A hang-up** is repaired at the shutdown, before the core is stopped, so a client that kills MICA a moment after closing stdin (maha waits `--stop-timeout`, 2 s by default, while the core's own stop can take up to 5 s) still finds the record closed; a SIGTERM or SIGKILL is answered by the repair at the next load
- **A bare Enter** (`resend`) carries no turn context, so it leaves the `[resumed: ...]` line for the next message; a harness resumes with a `line` (a claude core cannot resend anyway)


## Managing agents

**Viewers and editors** (`/file-view <path>`, `/file-edit <path>`): a viewer is a read-only view of one file, for the human, beside the conversation in FXMacroscope; an editor is a text editor on one file, for the human. The macro harness owns both (fx-agents-arch's `docs/viewer-sessions-design.md` and `docs/editor-sessions-design.md`); MICA only asks for one. They were `/open-file-viewer` and `/open-file-editor` before 3.49.0 (aliases for one release), and the viewer's `/open-file` before 1.90.0, with no alias kept.

- **The path** is read as the file tools read it: relative to the conversation's working directory, or absolute (`$/…` is the microspace root, `~/…` the home directory, and the long forms such as `$(microspace-config)/…` and `$(macrospace)/…` expand too; an unknown name, a retired `$$/`, or a root with no value here is the command's error). The file must still be inside the microspace
- **It must be an existing file inside the microspace,** once its symlinks are resolved. A missing file, a directory, and a file outside the microspace are each refused with the reason
- **An editor opens UTF-8 text up to 5 MB** (a byte-order mark allowed). A binary file, another encoding or a larger file is refused with the reason, pointing at `/file-view`
- **It needs the macro harness.** The harness that spawned MICA says so on MICA's standard input (the `harness` line, naming the `viewer` and `editor` features). Without that line (a plain terminal, a direct connection), or without the kind's feature in it, the command is refused, saying why
- **What it does:** MICA sends the `open-file-viewer` or `open-file-editor` event with the file's path relative to the microspace root, and the harness starts the session. The transcript shows "Opened a viewer: docs/images/concepts.svg" or "Opened an editor: docs/notes.md", whether the human typed the command or an agent called it
- **A new window** (`/file-view --window <path>`, the tool's `window`: 112412): the event carries `window`, and the macro harness tells FXMacroscope to show the viewer alone in a new window, whether or not the agent is shown. It needs the `viewer-window` feature on the `harness` line; without it the command is refused, saying the harness can't open a new window. `/file-edit` takes no `--window`
- **The agent's answer says "asked":** MICA can't know what FXMacroscope showed, so the `file-view` tool answers "Asked FXMacroscope to show PATH beside your transcript, in each window where you are selected", or "… in a new window (not on the phone); it opens behind any other app the user is using". The transcript's line stays "Opened a viewer: PATH": both scopes find the clickable path by those words
- **Nothing closes a viewer or an editor but the human,** in the front end: there is no command, tool or event for it
- **No model sees what they show:** the tool result is only the confirmation line, and no model types into an editor
- **A write to a file open in an editor is noted.** The harness tells MICA which files of its microspace are open in editors (the `editors` line), whenever that changes. An `edit-file` or `write-file` result on one of them ends with a note: the file is open in the human's editor, their edits save within a second, so read it again before editing it further. The write still goes ahead; the editor reloads it, or merges. A result on any other file carries no note

**Deleting a conversation** (`/agent-delete [target]`):

- **To the Bin:** a delete moves the agent's folder (its whole package, `agent.json` too) to the Bin with `NSFileManager`'s `trashItemAtURL`, so the Finder's Put Back brings it back; its tmp folder is removed; off macOS it is removed
- **Put Back's limit:** macOS records where an item came from only for the first item a process trashes, so a second `/agent-delete` in one session may lack Put Back (drag it back instead); the one-shot below trashes one item per run, so it always has it
- **Another conversation:** it is deleted, and nothing else changes
- **The current one, in a terminal** (or any client but a macro harness that ends sessions for it): it is deleted and a fresh conversation starts in the same session
- **The current one, under a macro harness** that says it ends the session for it (the `harness` line names `conversation-deleted`): it is deleted, MICA sends `conversation-deleted` as its last event and exits; the harness ends the session and the front ends drop its row. No fresh conversation starts. An agent's call through `run-slash-command` still needs the human's y/N, and ends the session once the turn's results are saved
- **The mail recipient:** if the deleted conversation was the microbox's recipient (`$/.microbox/config.local.toml`, which names it by its stamp, or by its directory name before fx-macromail 0.9.0), MICA drops it with `fx-macromail recipient --clear`, so mail follows as usual; if that fails, a warning says so (mail passes over a deleted agent anyway)

**Deleting from the command line** (`fx-microharness --delete-agent TARGET [--json]`): the same delete, once, for a program (a macro harness) to call, with no session and no model; run in the microspace.

- **TARGET** is a stamp prefix, name, time or slug, as for `/agent-delete`; archived conversations (`z_archive/`) never match
- **Exit codes:** 0 deleted, 1 I/O error (or not a microspace), 2 usage error, 3 not found, 4 ambiguous, 5 held by an active agent (nothing is deleted)
- **Output:** stdout `moved NAME to the Bin` (`deleted NAME` off macOS; with `(it was the mail recipient: cleared)` when it was); errors on stderr as `fx-microharness: error: MESSAGE`
- **`--json`:** stdout `{"deleted":NAME,"bin":PATH,"mail_recipient_cleared":BOOL}`, where `bin` is where it went in the Bin (null off macOS); stderr `{"error":KIND,"message":TEXT}` with KIND `not-found`, `ambiguous` (plus `matches`), `locked` or `io` (plus `conversation`)
- **The mail recipient** is cleared as for `/agent-delete`; a failure to clear is a warning on stderr and the exit stays 0

**Renaming an agent from a front end** (a macro harness's `rename-agent` request, answered by `agent-renamed`; the `hello` names the feature `rename-agent`):

- **Idle at the prompt:** the agent is renamed at once, as `/agent-rename` does (`-{slug}` appended to its stamp, the typed name kept in its `meta.json`), `conversation-changed` carries the new `id` and the same `stamp`, a `[renamed to NAME]` note is filed, and the answer carries the new directory name
- **Mid-turn:** the rename is held, so the record and the core's files never move under a running turn. The answer comes at once, `ok` and `pending`; the rename is applied as the prompt loop comes round, and the later `conversation-changed` shows it. A failure when it is applied (the name was taken meanwhile) is a transcript notice only. A second request while one is held replaces it
- **Refused at once,** with the reason as `detail`: a file agent (it is named by its file), a name that leaves no slug, a slug another agent has
- **The tools follow:** the next turn's tools see the new directory name in `$MICA_AGENT` (the core and the toolbox are restarted for it); `$MICA_AGENT_TMP` is under the stamp and does not change. The restart ends the agent's Chrome session (it belongs to the directory name), so a Chrome read pass is dropped and the next Chrome call opens a session again
- **Anything kept per agent is keyed by its stamp,** never its directory name, which a rename changes (the suite rule in fx-microprotocol's `docs/rename-agent.md`); MICA keeps nothing under the name

**Renaming from the command line** (`fx-microharness --rename-agent TARGET NAME`): the same rename of an inactive agent, once, for a program (a macro harness) to call, with no session and no model; run in the microspace.

- **TARGET** is a stamp or a directory name (a slug, a prefix or a time work too, as for `/agent-delete`); archived conversations (`z_archive/`) never match
- **Exit codes:** 0 renamed, 1 refused (a name another agent has, a name with no slug, no such agent, an ambiguous target, an I/O error, or not a microspace), 2 usage error, 3 held by an active agent (nothing is renamed); any other code is a refusal
- **Output:** stdout the new directory name; a refusal on stderr as `fx-microharness: error: MESSAGE`

**Making a copied package an agent** (`fx-microharness --new-agent-from-copy PATH`): for a macro harness's `new-agent-from-copy` request, once, with no session and no model; run in the microspace (`copy_convo.rs`, the store's `new_agent_from_copy`).

- **PATH** is the package folder, from the microspace root or absolute; it must be a live package of this microspace (not archived)
- **What it does:** a new stamp, claimed as for a new agent, in `agent.json` and `conversation/meta.json` (with this microspace as `root`); `conversation/claude-session` deleted, so the core starts afresh from the record; any copied `mica.lock` removed
- **Exit codes:** 0 made, 1 refused (no live package there, an I/O error, or not a microspace), 2 usage error, 3 held by an active agent (nothing changes); any other code is a refusal
- **Output:** stdout the new stamp; a refusal on stderr as `fx-microharness: error: MESSAGE`

**The agent store** is `.microspace/agents/`, the only directory a new agent goes in; `convos/` is never created, and the program reads only `agents/`. A microspace that has `convos/` and no `agents/` has not been upgraded: startup refuses, naming the command, `uv run ~/.config/fx-agents/skills/fx-agents-install/upgrades/agents-dir.py --root ~/Development/fx-agents --all-quiet` (with `--microspace <path>` in place of `--root` for a straggler; `--dry-run` shows what would move; run it with every session quit), and the path, and moves nothing. `--check-data` lists nothing for such a store. `--list-convos` and `--delete-convo` are aliases of `--list-agents` and `--delete-agent`; a startup argument or config file that uses an old name draws a one-line note, not an error. `.microspace/.gitignore` gains `agents/` at startup.

**Listing from the command line** (`fx-microharness --list-agents [--json]`): the conversations of the microspace it runs in, once, for a program to call (fx-macromail, a macro harness), with no session, no config, no provider and no network. A Rust program uses the `microharness-convos` crate instead (its README).

- **Order:** most recently active first; archived conversations (`z_archive/`) and folders that are not conversations are never listed
- **Text:** one line each: the short name, when it was last active, the directory name, and `[in use: WHO]` when a live session holds it; `no agents` for none
- **Exit codes:** 0 listed (an empty list is not an error), 1 not a microspace, 2 usage error
- **The short name** is the slug if there is one; else the stamp's six-digit time (`HHMMSS`) if no other unnamed conversation of the microspace has it; else the full stamp
- **`--json`:** one JSON array on stdout, `[ITEM,…]` (`[]` for none), exit 0; errors go to stderr with a non-zero exit; each ITEM:

| Field         | Type        | Meaning                                                                                                         | Stable |
| ------------- | ----------- | --------------------------------------------------------------------------------------------------------------- | ------ |
| `stamp`       | string      | `YYYY-MM-DD-HHMMSS±HHMM`, the conversation's identity, kept by a rename                                         | yes    |
| `id`          | string      | the directory name under `agents/`: the stamp, plus `-SLUG` when named                                          | yes    |
| `slug`        | string/null | the name part of `id`, or null for an unnamed conversation                                                      | yes    |
| `short`       | string      | the short name above                                                                                            | yes    |
| `last_active` | string      | RFC 3339 with offset, e.g. `2026-11-15T12:04:31+11:00`: `meta.json`'s `last-active`, else the stamp             | yes    |
| `last_human`  | string      | RFC 3339 with offset: `meta.json`'s `last-human`, when a human last spoke to it; **absent** (no key) when never | yes    |
| `starred`     | bool        | `meta.json`'s `starred`: `true` when the agent is starred; **absent** (no key) when not                         | yes    |
| `held`        | bool        | a live session holds the conversation's lock (stale lock records are cleared as they are met)                   | yes    |
| `about`       | string/null | a file conversation's subject (`meta.json`), else null                                                          | yes    |
| `name`        | string/null | the name as typed, before it was made a slug                                                                    | no     |
| `holder`      | string/null | who holds it (`pid N, started …`), null when not held                                                           | no     |

A new field may be added to an item, but a stable field never changes meaning or goes; read the fields you use by name and ignore the rest. The text form is for people and may change.

**Renaming the mail recipient** (`/agent-rename`, or `/agents rename`) changes nothing for mail: fx-macromail names a conversation by its stamp, which a rename keeps, so the recipient, nominated or not, stays the same conversation.

**Attachments** (`/attachments`): the way out of a conversation an attachment poisons --- an image a provider refuses for its size is otherwise re-sent at every request, so every retry fails the same way.

- **Bare** lists the attachments the current segment's tool results carry, numbered from 1: the file name, the tool and entry it came with, its type and byte size, its pixel size for a PNG, JPEG, GIF or WebP, and a warning for one over 2000 px or too big to send.
- **`drop <n>`** moves the file into `attachments/dropped/`: the micro core re-reads attachments at every request and skips a missing one, so the very next request goes without it. Nothing is deleted and the record is not rewritten.
- **`shrink <n>`** re-encodes an image in place to 2000 px on its long side (as Claude Code resizes images), with macOS's `sips`; the original waits in `attachments/originals/`. An image that already fits, or a file that is not an image, is refused.
- **Shrunk on store:** a PNG or JPEG over 2000 px is shrunk the same way when a tool's result stores it, so the listing shows it shrunk, and `restore <n>` sends the original instead. Other formats are stored as they are. If `sips` fails, the original is kept and sent, with a warning.
- **`restore <n>`** undoes a drop or a shrink.
- **The model sees a stand-in** for a dropped image: the micro core sends `[attachment NAME removed]` in its place, beside the tool result's text.
- **On the claude core** the listing is the same, but `drop`, `shrink` and `restore` are refused, saying why: Claude Code keeps the images it was sent in its own session and sends them again itself, so changing the stored file changes nothing it sends.
- **A refusal points here:** when the core reports a model error that reads like an image-size refusal, a warning follows naming the attachments in context over 2000 px (or, with none, just pointing at `/attachments`). An error that reads like a request too big for the provider's route --- a broken pipe, a connection reset, a 413, "payload too large" or "request entity too large", as a proxy such as Portkey gives for a large image upload --- gets a warning too, naming the images still sent, but only when the context carries one. Nothing is shrunk without the human's command.

A line counts as a slash command only when its first word has no further `/`: `/Users/alice/x.py explain this` is sent to the model as a prompt.

The launch directory must be a microspace: startup refuses (and exits before creating anything) when it has no `.microspace/` subdirectory, unless `--anonymous` is given, and refuses the home directory even if it has one, flag or not. The harness never creates a microspace `.microspace/`; make one by hand with `mkdir .microspace`.

**Anonymous microspaces** (`--anonymous`): a plain folder, with no `.microspace/`, opens as a microspace of its own --- the way FXMacroscope opens any folder, and `mica --anonymous` from a terminal too.

- **Nothing is written into the folder.** What its `.microspace/` would hold --- conversations, `MEMORY.md`, the transfer dir, the Claude core's work dir, and a `tmp/` --- lives in its anonymous state dir, `$(user-state)/anonymous/<slug>/`, which is what `$(microspace-config)/` names in the session (the system prompt says so, with the path)
- **The slug** (fx-microprotocol's `anonymous_slug`) is the folder's absolute path made readable, plus a hash for uniqueness: the path without its leading `/`, each `/` turned to `-` and every other character outside `[A-Za-z0-9._-]` to `_`, cut to its last 200 characters; then `-` and the path's FNV-1a 64-bit hash (of its UTF-8 bytes, no trailing `/`) as 16 lowercase hex digits. `/Users/alice/My Notes` is `Users-alice-My_Notes-<hash>`
- **Only the user's tiers apply:** tiers 1 and 2 (`$(user-config)/microspace.toml` and `microspace.local.toml`); no microspace tier is read, not even from the state dir; and `TMPDIR` is `$(microspace-config)/tmp/` unless the user's own tier 2 sets it (the shipped `TMPDIR` and `$/` write allows are left out, as they would write into the folder)
- **The instructions** are the global `AGENTS.md` and rules, plus the folder's own `AGENTS.md`, if it has one
- **The sandbox** is tiers 1 and 2's rules alone, so the session reads (or writes) only what they grant. For read access to the folder, tier 2 needs a rule on the session's root, ahead of any deny that covers it: `{ action = "allow", op = "files-read", path = "$/" }`. Without one, the startup and `--check` say so, naming the first rule that matches instead
- **Never home, or above it:** `--anonymous` refuses the home directory, `/`, and any other directory holding the home directory, since the global `$/` read rule would then expose all of home (`~/.ssh` included)
- **A folder that has a `.microspace/`** opens as that microspace, flag or not
- **Clients** learn it from the `hello`: an anonymous session's carries `"anonymous": true` and its `dotdir` ([protocol.md](protocol.md))

**The scratch microspace** (`--scratch [NAME]`): a place for agents that belong to no project. Every conversation lives in a microspace, so they share one: the only microspace of the scratch macrospace (fx-microprotocol's docs/scratch.md), and each scratch start is a new agent in it.

- **Where:** the folder `scratch/` in the scratch macrospace, `$(user-state)/scratch/` (both made on first use, the macrospace with its `.macrospace/config.toml`): `$(user-state)/scratch/scratch/`. A start finds it and adds an agent; it never makes another folder
- **What it holds:** `.microspace/config.toml` (all of `$/` read-write, its config folder read-only but for `AGENTS.md`, rules, skills and transfer, and `fetch-url` to any https host), `.microspace/AGENTS.md` (what a scratch space is), and `tmp/`, its `TMPDIR`. Its config is its own, to edit freely: a start writes a missing file again, and never overwrites one that is there
- **What the agents share:** the microspace's `.microspace/MEMORY.md` (one for all scratch agents, as for any microspace's), its `AGENTS.md` and rules, and `tmp/`, whose per-agent folder `tmp/<stamp>/` is still each agent's own `$(tmp)/`. Nothing else crosses: each agent has its own conversation, lock and record
- **MICA opens it as if launched there,** with a new agent; with a NAME, the agent is named so too (its folder `<stamp>-<slug>`, the name as typed in its meta), which is how a list shows it. A NAME an agent of the scratch microspace already has (by its slug) is refused, as `--name` refuses a taken one, and MICA exits 1 with nothing started
- **Not with** `--anonymous` or `--file`; a CONVERSATION argument has no place either, since the agent is always new: the positional argument is the agent's NAME. A NAME that makes no agent name (as `--name`'s: no ASCII letters or digits) is refused, and MICA exits 1. Two starts with one NAME at the same moment can both pass the check; the second's rename then says the name is taken and its agent stays unnamed
- **The agent cap:** the macro harness's cap on active agents per microspace is its own check (on `start-agent`); MICA adds none for scratch, so what it does to the one scratch microspace is the macro harness's to decide
- **Folders made before:** the per-start folders `<YYYY-MM-DD>-scratch-<HHMMSS>` and `<YYYY-MM-DD>-<slug>` are the macro harness's to merge into `scratch/` (from 1.175.0); MICA never reads or moves them
- **No move:** there is no `/scratch-move`; with one scratch microspace there is nothing to move

**`$(microspace-config)/` is the same everywhere:** fx-microprotocol (from 1.73.0) resolves a folder's dotdir as its `.microspace/` when it has one, else its anonymous state dir, so `$(microspace-config)/` in a `[toolbox]` rule, the toolbox's microspace script tier and the `MICA_MICROSPACE_DOTDIR` scripts see all name the state dir too (the toolbox needs a build on that release).

Launch flags: `--provider NAME` (`-p`) overrides the provider for this launch; `--model NAME` (`-m`) overrides the model of the provider the same way (a name, a fragment or a raw id; with `--safe-mode --provider-url` it is the endpoint's model id); `--anonymous` accepts a plain folder (above); `--scratch [NAME]` makes a scratch microspace and opens it (above); `--name NAME`, `--pin-provider P`, `--pin-model M`, `--tier T`, `--starter CODE/STAMP` and `--role ROLE` start a new agent for another (the harness's `start-agent`, above): they need no CONVO (or `-`), and not `--file` or `--scratch`; the first positional argument `CONVO` opens that conversation, or `CONVO -` starts a fresh one; `--export-env` prints the merged tool environment for a `.envrc`; `--check` validates every config tier and the setup (tier 1 and the system prompt against the shipped ones, required keys, provider, and the api key as a degradation, rules paths, curated scripts, write grants reaching a curated-script dir or the microspace's `.git/`; with `--anonymous` in a plain folder, its `$(microspace-config)/` and whether the rules let the sandbox read the folder) and exits --- 0 all clear, 1 fatal, 2 degraded-but-startable, naming each finding (a broken setup gets diagnosed, not a raw refusal). A conversation another live agent holds is never opened: the holder is named and the rest are listed. `--safe-mode` starts with a broken config's bad parts left out (below).
