# File agents design

File agents (editor and viewer agents): what they are offered and how a file session runs. Folder agents' tools are [tools-design.md](tools-design.md).


## Behaviour


### File agents

A file agent (an editor agent or a viewer agent) is an agent about one file, beside its view: the file's editor (or viewer) in the macro harness, with the file's own conversation next to it. The macro harness starts MICA for it on the first message, in **file mode** (a file session, in the protocol's word), and MICA is then a folder agent with that file in front. The wire is fx-microprotocol's `docs/file-sessions.md`; the design is fx-agents-arch's `docs/file-sessions-design.md`.

- **One kind of agent** (fx-agents-arch's `docs/2026-12-02-one-kind-of-agent-design.md`): every agent is a folder agent; a file agent is one with a file attached
- **The attachment comes from the package:** `agent.json`'s `about` names a file beside the package, and `meta.json`'s `kind` the view (a viewer when absent); it is read at the start and on every switch or new agent
- **A lost agent** (its file gone from beside the package) runs as a plain folder agent

- **Starting:** from the package alone, or `fx-microharness --file docs/notes.md --view editor CONVERSATION` (which wins over the package), the file relative to the microspace root (MICA still runs at the root), the view `editor` or `viewer`, and the file's conversation (`-` for a file with none yet: MICA makes it then)
- **What it's about:** the conversation's `meta.json` gains `about` (`{"kind":"file","path":...,"file_id":{"device","inode"}}`), written on start whatever it held (the harness's flag is the truth), and again whenever the file moves; every other field is kept
- **Found again when it moves:** `about` also records the file's ID (with its volume) and a hash of its content, and a folder agent's conversation records its working directory's identity (`cwd_id`). At the start of a file session whose file is no longer at its path, MICA looks for it by its ID, then by its content within the microspace: one match re-pairs the agent to it, several are left for the macro harness to offer, none is an orphan
- **The editor on every message:** FXMacroscope sends the editor's context (the human's cursor or selection) with every message to a file agent, with the text's revision: `[editor: $/docs/notes.md, rev 7, line 2 (2:1–2:13) selected:` and the selection in `«»`
- **The file on every message:** with no editor context on a message, the harness itself puts `[file: $/docs/notes.md]` before the `[cwd: ...]` line, so the agent always knows which file "this document" is, and where it is after a move
  - this is now for a file shown only in a viewer (or with the View tab in front), and for a message from FXIsoscope
- **Its working directory is the file's directory:** at start, and at every resume, the working directory (and so its shells', and the `[cwd: ...]` line) is the directory that holds the file, so a relative path means beside the file; `$/` and `$MS` stay the microspace root. A launch's `--cwd` outranks it. When the file moves to another directory the working directory moves with it at once, unless the agent has `cd`'d elsewhere itself; a file in a directory that no longer exists changes nothing
- **Its own system prompt section**, `File session`: the file is in front and is the agent's focus, and the agent may do anything a folder agent may. It names no path (the file can move; each message names it), and says "this file" and "this document" mean it
  - it says what an `[editor: …]` line means: the human's cursor or selection when they sent the message, as `LINE:COLUMN` in the editor's text at that `rev`, unsaved edits included; "here" is the cursor, "this" or "the selection" the selected text, and "this file" still the file
  - in a viewer view it adds that `read-file` gives the saved file, which may differ
- **The folder agent's abilities, all of them:** the shells (under a harness that offers them, as in a folder session), your `$` and `$$` lines, the scripts, the network under the rules, the slash commands, and `start-agent`/`list-agents` (under a harness that offers them)

**The tools offered** are the folder agent's, none taken away, plus these:

| Tool                                           | View   | What it does                                                                                                                                                                                                                             |
| ---------------------------------------------- | ------ | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `editor-read`                                  | editor | the file as its editor holds it now, unsaved edits included: its revision (`rev`), its state, your selection or cursor, the numbered lines; paged like `read-file`                                                                       |
| `editor-edit`                                  | editor | `changes` (`{old_string, new_string}`, each found once, in order) against `base_rev`, made by the editor: you see them at once, as one undo step, and it saves them. A stale `base_rev` is refused with the fresh text, to retry against |
| `editor-select`                                | editor | selects a span to show you a place: `text` found once, or `from`/`to` as `LINE:COLUMN` (a bare line: its start, or for `to` its end)                                                                                                     |
| `write-file`, `edit-file`                      | editor | on the session's file only, they become editor edits (origin `conversation`), so they land in the undo history; other files are written as usual. In a viewer view, or with no editor open, they write the file as usual                 |
| `file-list`, `file-search`                     | both   | list a folder of the microspace (the session's `ls`), and search its text files for a string or a regex (its `grep`); read only, sandboxed, leaving out what `.gitignore` ignores unless asked                                           |
| `file-rename`, `file-duplicate`, `file-create` | both   | rename or move the file (the conversation follows it), copy a file, make a new one; each sandboxed, never overwriting. The files the session makes are its to write too                                                                  |

- **The `chrome-…` tools** are unsandboxed-only too, and offered (and callable) only where `[toolbox.chrome] enabled = true` is set in a config tier (the shipped defaults set it; off when absent); the five-minute pass never covers one, and an open pass lets none through
  - **Every call asks,** the prompt saying what it does and, for an open, a read, a screenshot or an action, the host (an open's is the URL's, read as a browser reads it; any other's is the one the model names). The toolbox refuses a call whose host is not the live tab's, and holds a navigation to another host
  - **The read pass:** at the prompt of a `chrome-read`, `chrome-screenshot`, `chrome-tabs` or a `scroll` of `chrome-act` that names a usable host, `r` approves the call and the like on that host (lowercased, matched exactly, no subdomains) until the agent's session ends, a new conversation starts or a `chrome-close` succeeds (a Chrome the broker restarted, or one you quit by hand, does not end it: an open always asks); `chrome-tabs` is covered once any host is. A call with no usable host, an `open`, a `close` and every other action always ask; `5` approves one call and opens no pass
  - **One Chrome session per agent session:** the first call starts the broker, and quitting or a new conversation ends it, with the read pass; a `chrome-close` ends the read pass too
  - **A screenshot** reaches the model as an attachment; `[toolbox.chrome]` `enabled`, `allow` and `deny` are typed and checked when a config file loads (`allow` and `deny` are the toolbox's to apply, and `allow` never skips this prompt)
- **`unsandboxed` stays:** an attached agent has every tool's `unsandboxed`, and the unsandboxed-only tools (`render-web-page`, `chrome-*`), as any folder agent has; the file primitives alone have no unsandboxed form
- **An editor may not be open:** an agent of kind editor resumed or switched to has no view beside it until the human opens one
  - **It counts as open** when the agent was launched with `--view editor`, or once any `view-event` is heard (the editor sends one as it opens)
  - **It counts as closed** at any other start or switch, until a view is heard
  - **A refused frame changes nothing:** the harness's refusal means a bad frame, never a closed editor (closing the file ends the session); it is the tool's error, and the editor stays open
  - **While none is open,** an `editor-*` call is refused at once, saying so; `write-file` and `edit-file` write the file as usual
- **The editor never hangs a turn:** a view that refuses a frame answers with a diagnostic, which is the tool's error at once; an answer that never comes ends the wait after 15 seconds, as the tool's error; ⌃C cuts a wait short
- **The file moves, the conversation follows:** after `file-rename` of its file, MICA writes `about` and tells the harness, which moves the view; when the harness follows the file elsewhere (a rename from outside), MICA works on the new path and writes `about`
- **Switching and new agents run as for any agent:** a switch hands the agent to a new MICA, whose start attaches the file its package names, or none; `/agent-new` always makes a folder agent with no file
- **`/agent-rename` is refused:** an attached agent is named by its file, so the file is renamed instead
- **`end-agent`** is offered to an attached agent another agent started, as to any
- **Outside file mode** the file primitives and the editor tools are never offered, and the primitives never run unsandboxed anywhere


## Implementation


### File mode

`fx-microharness --file PATH --view editor|viewer CONVERSATION` (fx-microprotocol's `docs/file-sessions.md`) sets `file_mode`'s state after the config loads; with no `--file`, `file_mode::attach_from_package` sets it from the package (`attachment_of`) after `conversation::launch`. The state holds the file (made relative to the root by `relative_path`), the view, and the files the session made. Everything else reads it:

- **Startup** (`entry::start_session`): `file_mode::write_about` writes `about` into its `meta.json` (`About::File`, its `FileId` read from disk). `Meta` keeps the keys it doesn't know, since the macro harness rewrites the file too
- **The working directory:** after `pair_at_start`, `entry::start_session` calls `workdir::start_at_home(args.cwd.is_some())`, which stores the agent's landing directory (its home, else the root when that is gone; `file_mode::default_home` is the directory holding the file) as the conversation's `cwd` unless the launch gave `--cwd`; so a start and every resume begin there. `follow` (a move by the session's own `file-rename`, by the harness's `file-moved`, or found by the start's ladder) calls `workdir::follow_home(old home, new home)` (the old home from the mover's own `from`, since the toolbox's reply has already set the files to the new ones), which moves the working directory (and announces it) only when it is still in the old home and the agent has no `home` of its own (a set home does not follow the file)
- **The tool list** (`dispatch::model_tools`) passes through `file_mode::tools`: in file mode it keeps every tool and adds the editor tools' definitions for an editor view; outside it drops the file primitives, which mitp 1.95.0 put in the shipped tier.
- **A call** (`dispatch::run_tool`) in file mode goes first to the editor tools (`file_mode::view::run`), or, for `write-file`/`edit-file` on the attached file in an editor view, to `view::write_through` (a read, then one `editor-edit` of the whole text, an append, or the `edits`); the primitives (`file-list` and `file-search`, which read, among them) to `tools::file_primitive` (a banner, then the shipped-tool path, always sandboxed). `run_script` and the script-tool path refuse the primitives by name, so no runner reaches them
- **The toolbox:** `tools::session_argv` appends `file_session::toolbox_file_args` (`--file`, every `--file-made`) to every spawn, serving or one-shot. `runner_output` hands each reply to `file_mode::took_reply`: its `file_mode` replaces the files, and a `file_moved` (the session's own `file-rename`) moves the state, writes `about`, and emits `Event::FileMoved` (`file-moved` out)
- **Inbound** (`conversation::replay::answer`, on the JSONL reader's thread): `view-event` goes to `file_mode::view::heard`; `file-moved` to `file_mode::moved_by_harness`, which moves the state, writes `about`, and sends a serving toolbox the `file_moved` control line
- **The prompt:** `rules::build_system_prompt_from` adds a `File session` section (`file_mode::prompt_note`), naming no path so a move doesn't rewrite the cached prompt; `$`/`$$` lines and the slash commands run as in a folder session
- **A switch or a new agent** (`slash_commands::switch_convo`, `new_convo`): both hand the agent to a new MICA (`switch::request`), whose start attaches the file; `/agent-new` calls `file_mode::stop` before `start_new`, so the new package is not made beside the file

**The editor tools** (`file_mode/view.rs`) are the editor protocol's own frames. A tool registers one waiter (the awaited answer and a channel), then emits `Event::ViewInput`; `heard` first folds every frame into what is known (the last state, the text at a revision assembled from its chunks and kept in step with each `editor-changes` by `editor::apply_changes`, forgotten at a gap; the selection, mapped through changes), then hands the frame to the waiter if it is the answer: tagged with its tag, or for an edit the `editor-changes` with origin `conversation` and its `base_rev`, for a selection the `editor-selection` with origin `conversation`. Tool calls run one at a time, so one waiter is enough.

- **`editor-read`** sends `editor-refresh` and takes the state, the content's chunks and the selection (while one is set) up to `editor-refreshed`, which ends the answer; a view that sends no `editor-refreshed` still answers once the text is whole and the wait runs out, and an `editor-refreshed` with no text before it is the read's error; a state with no text (refused, not text, too large, error) ends it with that
- **`editor-edit`** checks `base_rev` against the known text first (reading it when none is known): a stale one is refused with the fresh text and nothing sent. `old_string`s become UTF-16 offsets into the text as the earlier changes left it (the wire's rule). The process's `editor-edit-refused` `stale` is answered the same way, after a read
- **`editor-select`** turns `text` or `LINE:COLUMN` positions (`editor::offset_at`) into a span
- **Every wait** polls the channel in 50 ms steps, checking the abort flag (⌃C), until a 15-second deadline: a missing answer is the tool's error, never a hung turn. A `diagnostic` payload (the harness's or the view's refusal of MICA's frame, tagged with it) ends the wait at once as the error
- **The open flag** (`view::editor_open`): `file_mode::launch` (the `--file` and `--view` at the launch) sets it for an editor view; `start` (the package's attachment) and `stop` clear it; `heard` sets it for every frame, a refusal included. `view::run` refuses the editor tools while it is clear, and `write_through` passes the call on to the toolbox
- **Tests** stand a view in through `view::test_view`, whose answers are heard as the reader thread would hear them
