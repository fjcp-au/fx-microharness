# Streaming a running command's output: design proposal

**Status:** a proposal for the user, 2026-11-11 23:40+11:00. the user chose option (b) on 2026-11-12, shown only while the call's row is expanded. Built: fx-microprotocol 1.81.0 (the events), fx-microtoolbox 1.74.0 (control protocol 7), fx-microharness 1.80.0 (the relay, as technical-design.md describes it). One change from below: the wire `call` is the model's own call id, which the conversation's entries carry too, so a late watcher's tail finds its row. Backlog: fx-agents-arch `20261026204855-stream-the-output-of-running-commands-to-the-human-and`, with `20261026204854-allow-the-harness-to-run-background-processes`.

Recommendations are marked **Recommend**.


## Today, as the code stands

**One path for both cores.** Every tool call, from either core, reaches the same executor:

```text
micro core (fx-microloop)  --MCP, Unix socket---------------------->+
claude core: Claude Code --MCP stdio--> fx-nanomcp --Unix socket--->+--> fx-microtoolbox --serve (MCP face)
                                                                          |  control `call` (stdio)
                                                                          v
                                                                     the harness: banner, gate, credentials
                                                                          |  control `exec`
                                                                          v
                                                                     fx-microtoolbox --serve
                                                                          |  spawns, per exec
                                                                          v
                                                                     one-shot runner (fx-microtoolbox <policy>)
                                                                          |  request on stdin, one JSON reply on stdout
                                                                          v
                                                                     microprotocol::spawn::spawn_child
                                                                          (sandbox-exec ... sh -c, or the script)
```

- **The capture:** `microprotocol::spawn::spawn_child` (it moved from `mica-protocol` to fx-microprotocol; the toolbox's `session::spawn` wraps it). A reader thread per pipe fills a buffer capped at `MAX_CAPTURE_BYTES`, then drains and drops the rest, so the child never blocks. Nothing is visible until the child exits, times out, or is aborted
- **The runner** (`fx-microtoolbox` one-shot, `runner.rs`) turns the `Completed` into one reply, `{"ok": true, "result": "cwd: ...\nexit code: N\n--- stdout ---\n..."}`, cut to `MAX_TOOL_RESULT_CHARS` (`proc_result`), and writes it on stdout
- **The toolbox** (`serve.rs` `run_exec`) reads that stdout to the end and sends one `exec_result`. The harness (`tools.rs`, `cores::toolhost::exec`) turns it into the tool result, and the toolbox answers the MCP `tools/call`
- **Same for every command tool:** `run-shell`, the curated scripts (safe and unsafe), sandboxed or not; that is only the argv. The built-ins (`read-file`, `fetch-url`, ...) run as children too, but are short
- **The other path:** when no toolbox is running, the harness spawns a one-shot runner itself (`tools.rs`, `spawn_child` with the request on stdin). It is the same capture, and stays buffered under this proposal
- **The front ends see** `tool-banner` when the call starts, then nothing, then `tool-result`. Neither event carries a call id: a front end pairs them by order
- **The `$` shell gate** is not in scope: the front end runs that line itself and shows its output live already


## The options

**(a) A live tail in the terminal UI only.**
- In October this meant "the harness draws it". Today the terminal UI is fx-microscope, a wire client like any other, so (a) needs the same wire event as (b): there is no cheaper TUI-only path left
- **Recommend:** fold (a) into (b)

**(b) A tool-output event on the wire, for every front end.**
- **Cost:**
  - fx-microprotocol: a spawn variant with an output sink, and the event's type
  - fx-microtoolbox: runner frames, and `exec_output` on the control link
  - miha: relaying, throttling, the tail for late watchers
  - drawing it in mics, macs and isos
- **The model is untouched:** its tool result stays byte for byte what it is today, so no conversation, transcript or golden changes
- **Recommend:** build this

**(c) Incremental output to the model.**
- A model reads results at turn boundaries: no API lets it see a tool's output while that call is still running. "Incremental" therefore means the call returns early, with the output so far and a job still running, and later calls read more or wait: that is the background-processes item
- **Cost:** job lifetimes, a job table, approval semantics for later reads, the ^C interaction, and new tools; neither core changes
- **Recommend:** not as streaming. Do it as the background-processes item, after (b), on the same capture: a `run-shell` that passes a `detach-after` time returns the tail so far and a job id, and a `job` tool reads, waits or kills. That design gets its own note

**Throttling and the ring buffer, for (b):**
- **In the runner:** the reader threads also feed a sink. The runner coalesces and flushes a frame at most every 100 ms, or at 8 KiB, whichever comes first; it splits only at UTF-8 boundaries. It never blocks the pipe: if a frame can't be written, it is dropped and counted
- **In the harness:** per call, at most 4 `tool-output` events a second, coalescing what arrives in between. Over the rate, it keeps the newest bytes and sends `dropped` (the bytes skipped) on the next event. A front end shows the tail, not a log
- **The tail:** the harness keeps the last 16 KiB of each running call. A watcher that attaches mid-call gets it once after its `replay` (as with `usage-limits`), marked `tail: true`: "replace what you have". It's dropped when the call ends
- **Text:** ANSI escapes are stripped in the harness (the phone draws no terminal); `\r` is kept, so a progress bar can redraw its line; stdout and stderr come as separate `stream`s, in arrival order
- **What enters the final tool result:** exactly what enters today. The streamed output is display only, never recorded and never replayed after the call ends; the conversation keeps the `tool-result` as now


## The wire, for (b)

**fx-microprotocol `ui_events`, an addition under JSONL protocol 2 (a client that doesn't know it skips it):**

```json
{"type":"tool-banner","name":"RUN SHELL","args":"cargo test","attention":"plain","tool":"run-shell","arguments":{...},"call":"c17"}
{"type":"tool-output","call":"c17","stream":"stdout","text":"   Compiling foo v0.1.0\n"}
{"type":"tool-output","call":"c17","stream":"stderr","text":"warning: unused import\n","dropped":20480}
{"type":"tool-output","call":"c17","stream":"stdout","text":"...last 16 KiB...","tail":true}
{"type":"tool-result","tool":"run-shell","ok":true,"summary":"...","call":"c17"}
```

- **`call`:** an opaque id the harness gives each tool call, unique within the session. It's added, optional, to `tool-banner` and `tool-result` too, so a front end attaches the output to the right row, also once calls run in parallel. Absent on the old events: pair by order, as now
- **`stream`:** `stdout` or `stderr`
- **`text`:** the new text since the last event for this call, ANSI stripped, valid UTF-8
- **`dropped`** (optional): bytes skipped before this text, by the throttle
- **`tail`** (optional, true): the running call's tail for a late watcher; it replaces what the front end holds
- **The end of the stream:** the call's `tool-result`. A front end may also close the tail on `turn` end or `interrupt`. No `tool-output` comes after the `tool-result` with the same `call`
- **Not recorded, not in a replay's bracket.** `tool-output` is live state, like `usage-limits`

**The toolbox's control link (protocol 7) and the runner (protocol 2):**
- An `exec` request may carry `"stream": true`; the harness sets it only when the toolbox's `ready` says 7 or later
- With it, the runner writes `{"type": "output", "stream": ..., "text": ..., "dropped": N}` lines on stdout before its usual reply line. `run_exec` reads stdout line by line and relays each as `{"type": "exec_output", "id": E, "stream": ..., "text": ..., "dropped": N}`
- Without it, everything is as today


## The claude core

- **What Claude Code does with MCP progress** (code.claude.com/docs/en/mcp, read 2026-11-11):
  - A server's `notifications/progress` resets Claude Code's **idle timeout**: a call with no response and no progress for the idle window is aborted (30 minutes for a stdio server; `CLAUDE_CODE_MCP_TOOL_IDLE_TIMEOUT`)
  - A call moved to a **background task** (after two minutes) shows "the latest progress the server has reported" in `/tasks`
  - Nothing says the **model** sees progress: it gets the final result, as with any tool
  - MCP has no partial results: SEP-2998 (`notifications/tools/partial_result`) was a proposal and is closed
- **So for the claude core, (b) is the only way the human sees the output.** The harness relays it whichever core runs; Claude Code's own UI is headless under fx-microclaude
- **Progress is still worth sending, as a heartbeat:**
  - fx-nanomcp is a stdio server to Claude Code, so a quiet command (or an approval left waiting) is aborted after 30 minutes, and `MAX_SHELL_TIMEOUT` is 1800 s: the two limits sit on the same line
  - **Recommend:** the toolbox's MCP face sends `notifications/progress` (with the last output line as `message`) at most every 30 s while a call runs, when the call came with a `progressToken`. It sends nothing in the last second before the result: an open Claude Code issue (#102831, stdio) reports a progress notification written just before the result being rejected, with the connection logged as dropped. I couldn't open the issue through the sandbox's proxy; only its title and summary were read
  - The micro core's MCP client ignores the notifications (it reads only responses); no change there
- **A finding to check, apart from this item:** fx-microclaude sets no `CLAUDE_CODE_MCP_AUTO_BACKGROUND_MS`, and Claude Code backgrounds a main-conversation MCP call after two minutes, handing the model a task id instead of the result. Long calls in this conversation (the multi-minute release gate) came back inline, so it seems not to apply in fx-microclaude's headless mode. **Recommend:** set it to `0` in fx-microclaude anyway, so a Claude Code update can't change the turn's shape


## The order of work

1. **fx-microprotocol (mitp):**
   - `spawn_child` gains a sink (a channel of `(stream, bytes)`) beside its capture; the capture and its caps are unchanged
   - `ui_events`: `tool-output`, and the optional `call` on `tool-banner` and `tool-result`
   - the fixtures in `docs/protocol-catalog.jsonl`
2. **fx-microtoolbox (mito):**
   - runner protocol 2 (`stream`, the output frames, the 100 ms / 8 KiB coalescing)
   - control protocol 7 (`exec_output`)
   - MCP progress heartbeats, when the client asked
3. **fx-microharness (miha):**
   - call ids on the banner and the result
   - relay `exec_output` as `tool-output`, with the throttle, ANSI stripping and `dropped`
   - the per-call tail, sent after a `replay`
   - `stream: true` only to a toolbox on protocol 7
   - `protocol.md`, functional and technical design
4. **fx-microclaude (micl):** `CLAUDE_CODE_MCP_AUTO_BACKGROUND_MS=0` (independent; can go first). No streaming change
5. **fx-microloop (milo):** none beyond the mitp bump; a test that a progress notification on the socket is ignored
6. **fx-microscope (mics):** draw the tail under the running banner (the last few lines, in the spinner's place), replaced by the result
7. **fx-macroharness (maha):** passes `tool-output` through like any event; check its relay doesn't buffer per line in a way that defeats the throttle
8. **FXMacroscope (macs):** draw the tail in the row; relay it to the phone at a lower rate (1 a second), and include the tail in `/screen`
9. **FXIsoscope (isos):** draw the tail in the running row

**The tests that prove it:**
- **mitp:** the sink sees every byte the capture keeps, in order, per stream; a child that floods the pipe still never blocks; the capture's result is unchanged with a sink attached
- **mito:**
  - a runner fed `stream: true` writes output frames, then the reply; without it, the reply alone (the old bytes)
  - frames split only at UTF-8 boundaries, coalesced at 100 ms / 8 KiB
  - `exec_output` relayed with its id; overlapping execs keep their frames apart
  - a heartbeat only with a `progressToken`, and none in the last second
- **miha:**
  - an e2e over the fake core with a real toolbox: a `run-shell` that prints, sleeps, prints gives `tool-banner`, then two `tool-output` events with the banner's `call`, then `tool-result`; the model's result is unchanged (the goldens don't move)
  - the throttle: a flood gives at most the rate, with `dropped`
  - a `replay` mid-call gets the tail with `tail: true`; one after the call gets none
  - an old toolbox (protocol 6) gets no `stream` and the session works as today
- **micl:** the spawn sets `CLAUDE_CODE_MCP_AUTO_BACKGROUND_MS=0`
- **mics, macs, isos:** each draws a recorded `tool-output` fixture under its banner and replaces it with the result; an unknown `call` is ignored
