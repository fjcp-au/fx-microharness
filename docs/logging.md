# The harness's log

How fx-microharness logs, and what it tells its children about their logs. The scheme itself (the line, the levels, the files, rotation) is fx-microprotocol's `docs/logging.md`; the suite's design is fx-agents-arch's `docs/2026-12-05-better-logging-design.md`.


## The file

- **Where:** `$(user-state)/logs/fx-microharness/current.log`, shared by every agent's harness, each line with its pid
- **Who writes it:** every binary of this repo (`fx-microharness`, `mica`, `fx-microagent`, `microagent`), from `logging::init`, first in `entry::main`
- **A failed write** is dropped: the log is never the program's error


## The level

- **`--log-level LEVEL`** beats **`[harness] log-level`**, which beats info
- **Levels:** trace, debug, info, warning, error, critical; an unknown one refuses the start, naming the value
- **A one-shot command** (`--list-agents`, `--usage`, ...) loads no config, so it logs at info
- **Critical:** an error that ends the program (`Fatal::Message`) is logged as `cannot go on: ...`, beside its text on stderr; a message of several lines is a log line each, the rest indented under the first (the log would show a line break as `\n`); a panic in the main thread is critical too


## What it logs

- **info:** the session's start (version, level, the config files read) and its stop (exit code); each child started (pid; the toolbox's protocol), stopping, and stopped (how it ended); compactions (`compacted: 168811 to 6706 tokens, 0 kept`), the idle compaction; a usage limit reached and lifted
  - every approval's verdict, as `gate: approve <call_id|-> "<subject>" answered <answer> via <decide|terminal>: approved|declined`, then `, five-minute pass opened` or `, read pass opened` when it opened one
  - the call's id joins the line to the `approval` audit entry; `decide` means a macro harness hosts the agent, so its own `decide:` line says which app answered
  - the answer is its head alone (`y`, `n`, `5`, `r`, a choice id, `(eof)`); free text is `other`, and a comment is never logged
  - a one-shot command logs no start or stop line
  - a child that ended non-zero at a planned stop is still info: the line says the stop was planned and that the child's own log has the reason (fx-microclaude's, for Claude Code's status); an unplanned end (after `exited unexpectedly`, or a failed start) says only how it ended
- **warning:** a proxy denial (`fx-microproxy denied github.com:443 on the tools listener, in call ...`), so the line names the agent that asked: the proxy starts before the agent is opened, so its own line names none; a child killed because it did not end within the wait after its input closed; a turn that failed; what the session skipped (a client line that did not parse, a stray pacing answer, a replay for another conversation, an agent that does not read)
- **error:** a child that exited unexpectedly (the core, the toolbox, the proxy; with its exit status when known); a core's fatal error; an audit line not written
- **Never:** a secret, a token, the account's name, or the user's place; a client line's text only at debug
- **stderr is unchanged:** every note still goes there too


## The session log's events

The session log is no longer a YAML file: its events are lines of this log (fx-microprotocol 8.18.0's `sessionlog`; the design is fx-agents-arch's `docs/2026-12-06-conversation-records-design.md`).

- **The line:** `event: <kind> <fields as compact JSON>`, e.g. `event: tool-result {"tool":"read-file","call_id":"toolu_1","bytes":2048}`
- **Debug by default:** an event is a debug line unless it is listed below, so `[harness] log-level = "debug"` shows them all
- **info:** `core`, `compacted`, `idle-compact`, `cold-clear`, `context-clear`, `start-cache`, `usage`, `limit`, `limit-lifted`, `lock-record-cleared`, `session-yaml`
- **warning:** `limit-again`, `limit-retry`, `tool-call-stalled`, `segment-torn-line`, `toolbox-unreadable`, `toolbox-undeliverable`, `tool-ask-refused`, `mail-recipient-cleared`, `session-yaml-failed`
- **`net-report` by its event** (`netproxy::report_level`): `allowed` is debug, since the proxy reports every connection it lets through; `denied` and a reported web read are info (a denial's own warning is `denial_log_line`'s); the proxy's `warning` and `fatal` are warnings
- **error:** `record-failed`, `audit-failed`
- **No contents:** what a human or a model wrote stays in the conversation, never the log
  - `human-input` and `shell-escape`: the line's size (`bytes`), not its text
  - `human-decision`: the gate, the subject and the answer's word (`y`, `n`, `5`, a choice id); a comment after it by its size (`comment_bytes`); an answer that is no single short word is `other`, by its size (`answer_bytes`)
  - `tool-ask-refused`: the tool, the ask's kind and line type, and the command's size
  - the `question` gate: the sizes of the question and the answer
  - `tool-call` and `tool-result`: the tool, the call id and the size of the arguments or the result
  - `tool-result` also names the files the call attached (`attachments`), never their bytes
  - `beacon`: who it went to and whether it was sent, with the sizes of its subject and body
  - `toolbox-unreadable`: the line's type and size, never the line (an ask carries a command)
- **`core-stderr`** keeps a line's first 2 KiB, and its whole size
- **The tests** read the lines through `test_log::logged` (`lib.rs`), which captures a closure's lines at debug


## The agent

- **Each line names the agent** once the session has one: its macromail address, else its name
- **It follows the agent:** `conversation::set_current_path` calls `logging::follow`, and each child's start checks it again, so a rename shows in the next lines
- **Before the agent is opened** (the config, the proxy's start), lines name none


## The children

- **The level and the agent go in the environment:** `FX_LOG_LEVEL` (a level's name) and `FX_LOG_AGENT` (as above), never as flags, so an older child is not refused
- **Who gets them:** the core (fx-microloop or fx-microclaude, which passes them on to the relay), the toolbox and its one-shot runs, and the proxy
- **The `--features` probes** of the toolbox and the proxy get them too
- **The proxy starts before the agent is opened,** so it gets the level alone
- **The harness never reads them from its own environment:** a harness started in an agent's shell would take that agent's
  - each spawn sets them afresh (`logging::apply`, `logging::child_env`), removing an inherited `FX_LOG_AGENT` it has none for
- **The toolbox's environment is its tools' too,** so an agent's shells see them


## The microloop cage

- **fx-microloop writes its own log** from its cage, to `$(user-state)/logs/fx-microloop/`
- **The harness makes that folder before it starts the core,** and the cage names it among its writes (`cores::cage::profile`; [core-design.md](core-design.md))
  - the cage's write of the whole state dir covers it today; the named folder keeps it writable if that write is narrowed
- **The cage passes the environment through,** so the core gets `FX_LOG_LEVEL` and `FX_LOG_AGENT`


## Other programs' tables

- **`[microscope]`** is fx-microscope's (its `log-level`): a tier may hold it, and the harness leaves it alone, as it does `[mail]`
