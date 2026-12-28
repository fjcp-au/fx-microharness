# Context and usage design

Context management (idle compaction, cold resume), the usage limits and what happens at one, why MICA reports no workers, the Claude accounts and starting the next window, as the human sees them. The harness's code for them is in [agent-loop-design.md](agent-loop-design.md#implementation); compaction itself is the cores' ([core-design.md](core-design.md)).


## Context management

Long sessions stay affordable two ways:

- **streaming** --- progress shows from the first token (thinking dots, tool banners); the answer itself prints whole when its stream ends, so tables can be aligned;
- **compaction** --- when the prompt crosses the token threshold (`[agent.context] compact-at-tokens`, default 150k; a provider table's own `compact-at-tokens` overrides it while that provider is active, and a `/provider` switch moves the running core to the new provider's threshold; the claude core always uses the global one), everything but the system prompt and the last few messages is summarized by the model into one handoff message before the next turn, and the record opens a new segment that starts with the summary and the kept messages. `/context-compact` forces the same on demand. If the summary call fails (network error, CTRL-C), the conversation stays uncompacted and the session carries on. The threshold is also re-checked mid-run, between tool-call exchanges: a long autonomous run compacts in flight instead of dying against the provider's context limit. Mid-run only a real usage reading from the previous exchange triggers (never the estimate, which would thrash), and a failed summary never ends the run.

The next session's prompt line shows the context-fill percentage; compaction is final for the model's context --- the undo path is starting a fresh conversation --- but nothing is lost from the record: the segments before the compaction stay on disk, gitignored under `.microspace/agents/`. The mechanics are in [agent-loop-design.md](agent-loop-design.md#implementation) and the cores' designs.


### Idle compaction

A conversation left idle is compacted shortly before its prompt cache expires. While the cache is warm the compaction reads the history at a tenth of the input price; after expiry the next turn (or compaction) re-sends all of it at full price. Neither core does this on its own (Claude Code's idle compaction never runs under the claude core), so the harness does it, for both:

- **The timer** restarts at every API request the core makes (its `usage` event), not at your last message: a long turn keeps the cache warm. Each conversation has its own; only the current one is compacted
- **It fires** a sixth of the cache lifetime before expiry (at least 30 seconds before): ten minutes early for an hour's cache (at 50 minutes), 50 seconds for five minutes'
- **Only at the prompt:** no turn running, no question or approval open, nothing left for a bare Enter to resend, and the context at least `idle-compact-min-tokens` (the core's own measure: its context fill, as a share of the compaction threshold)
- **Never races you:** it takes `/context-compact`'s path, and a message you send while it runs waits for it, then goes as usual
- **Once:** the compacted context isn't cached yet, so the timer waits for the next request
- **It says so** in the transcript: `[compacting while idle, before the prompt cache expires]`
- **The countdown:** each prompt tells the front end when the cache expires (the last request plus the lifetime, whether or not idle compaction is on), so it can show how long a reply still reads the history from the cache: fx-microscope's prompt, `42% · cache 4:12`; nothing when the lifetime isn't known
- **The cache lifetime:**
  - the claude core: an hour (Claude Code's cache writes), or five minutes while the Claude subscription is on usage overage (the core's `usage-limits` event says so)
  - the micro core: the provider table's `prompt-cache-ttl` (`"5m"` or `"1h"`), which an `anthropic-messages` provider also asks the API for; unset, an `anthropic-messages` provider's is five minutes (the API's default), and any other provider (automatic caching with no stated lifetime, such as Fireworks or Z.ai) gets no idle compaction
- **The settings,** in `[agent.context]`, each overridable by a provider table's own key of the same name (the claude core takes the global ones):
  - `idle-compact = true`: the switch (default on)
  - `idle-compact-min-tokens = 100000`: the smallest context it compacts


### Cold resume

When you come back to a large conversation after its prompt cache has gone cold, the next request re-reads the whole context at full price (and, on a subscription, spends that much of the limit). MICA asks first, before the turn's first request:

- **Knowing it is cold:** the core can't say beforehand, so MICA reckons from the clock, as idle compaction does: the time since the conversation's last request against the cache lifetime (above; a core with no known lifetime gets no gate). The last request is kept in `cache.json` in the agent's directory at each `usage` event, so a restart, which is exactly when a cold resume happens, still knows it. A record from before the account and the prompt were kept is judged on the rest. Cold means:
  - the lifetime has passed since the last request, or
  - the model or provider is not the one the cache was written for, or
  - the Claude account is not the one the last request went to (each account has its own cache), or
  - the system prompt or the tool list changed since the last request (they open every request; MICA hashes what it sends, not Claude Code's own part), or
  - nothing is on record (an older conversation, or one just compacted or cleared)
- **Large means** the context is at least `cold-resume-min-tokens` (the last request's whole input; before one, the core's `percent` of its compaction threshold)
- **The gate** is an approval with four choices: **Send** (the default), **Compact first**, **Clear context** and **Cancel**. It comes before any turn's first request: a typed line, a bare Enter resend, and a line the harness started (mail, a carry-on after a restart); a resume after a usage limit meets it too (below). It does not come before `/context-compact` or an idle compaction. Its words give the size and why it is cold: `182k tokens to re-read uncached: the last request was 3 h 12 min ago, and the cache lasts 1 h`
  - **Compact first** compacts, then sends: the re-read happens once, on the summary. If the core reports its context no smaller afterwards, a notice says `[compaction failed; sending as it is]` and the line goes
  - **Clear context** clears in place: a compaction whose summary is the fixed note `[context cleared on 2026-11-26 at 18:22+08:00, before a cold resume: the earlier conversation is in the transcript and the record, not in this context]`, with no model call. The agent's address, name, mail thread and starter stay, and every earlier entry stays in the transcript and the record; only the context the model reads starts afresh. Under the claude core the claude session is dropped too, so Claude Code starts a new one from that note
  - **Cancel** sends nothing. The line is kept: a slash command (say `/context-compact`), a `$` line or a line the harness started leaves it; a bare Enter at the next prompt then sends it (and meets the gate again), and a message you type instead replaces it, with a notice. A resend has no line to keep
  - **A front end without choices** shows y/N: `y` is Send and a decline is Cancel
- **A turn the harness started** (no one typed it) follows `cold-resume-unattended`: `ask` (the gate comes up and waits; the shipped defaults set `send`), `compact` (compact first, then send) or `send`. A line you type always asks, whatever it says
- **Nothing answers it for you:** the five-minute pass does not cover it, `5` at it opens no pass, and no night or auto-answer path gives it a `y`; only `cold-resume-unattended = "send"`, written in the config, sends a harness-started turn unasked
- **A switch compacts first** (133819): the gate asks after the cache has gone cold; a switch compacts before it does
  - **Which switches:** `/provider`, `/model` and `/tier` (typed, or sent by another agent or the agent's own tools), and a default provider or tier that moves in the config, found at a turn's start; never the emergency provider's switches, on or off
  - **When:** the running core still holds the old settings, the last request kept in `cache.json` is within the cache lifetime, the context is large (as above) and the account is not limited
  - **Then** it compacts on the old settings (no question: a compaction on a warm cache is cheap), and the core moves
  - **A switch a tool makes mid-turn** waits for the turn's end; `cache.json` keeps the provider and model the turn's requests went to, not the config's at the turn's end
  - **A failed compaction** is logged and the switch goes on, cold as before
  - **Log:** `pre-cold-compact`, with `why` (`changed` or `account`), `tokens`, and either `skipped` (`cold`, `small`, `limited`, `no-account-compact`) or `after` (and `failed`)
  - **A Claude account switch** compacts under the old account (the one `cache.json` keeps): `compact` names it (mitp 8.35.0), sent only to a core whose `ready` claims `compact-account`; for a core that does not, it is skipped (`no-account-compact`)
  - **The cache lifetime** used is the running core's, read from the config after the switch
- **An install compacts first** (133819, `cores/prepare_cold.rs`; the wire is fx-microprotocol's `docs/prepare-cold.md`): the macro harness sends `prepare-cold` with the installed build's `system` and `tools` hashes (the two `--prompt-hashes` prints) before it installs, to a MICA whose `hello` names `prepare-cold`
  - **Same prefix:** the hashes equal this build's own (`prompt_change::running`): `prepare-cold-result` `skipped`, `same-prefix`, at once
  - **Else** the ask is held for the prompt: it is made when the prompt loop comes round (so one that comes mid-turn is made as the turn ends), and a prompt that waits is woken for it
  - **Then** `skipped` with `cold` (the cache is not warm: past its lifetime, no record, or another provider, model, account or prompt), `small` (under `cold-resume-min-tokens`) or `limited`; else `compacting` and, when the compaction is done, `compacted` (or `failed`, when the core reports its context no smaller; no retry: the cold gate is the fallback)
  - **Log:** `pre-cold-compact` with `ask: prepare-cold`, `why`, `tokens`, and `skipped`, or `after_percent` (and `failed`)
- **Each core start logs `start-cache`** (item 151128), one info line at the new core process's first `usage`:
  - **When:** a core process starts, at the first `usage` after it: the first core of the MICA process, and a new one after a model or role switch, the emergency provider or an exit
  - **Fields:** `cache_read`, `cache_created`, `input`, `account`, `model`, the hashes `system_prompt` and `tools` (never text)
  - **Against the last start:** `first`, `same_prompt`, `same_tools`, `same_account`, `same_model`, from `start-cache.json` in the agent's directory
  - **Context:** `gap_secs` from the agent's last request (`cache.json`) to when this request went out (the claude core's `usage` comes at the turn's end), and `reason`
    - **`reason`:** `new_agent` (no `cache.json` and no earlier start file), `resume`, or `core_restart` (a later core in the same MICA process)
    - **A compaction** drops `cache.json`: a resume after it reads `resume` with a null gap
  - **Reading it:** all `same_*` true, a gap under the cache's life and a low `cache_read` is a miss with no change
  - **Not first-call figures:** the figures are miha's first `usage`, which the claude core sends for its turn's last request (a cold start reads high there; the claude core's own `start-cache` line has the first call); `scope` says so
  - **Not done:** the 5-minute / 1-hour split (the usage event has none; micl's line has it)
- **Every call logs `usage`** (112327, `cores::usage_line`): one info line per `usage` event, numbers and ids, no text: `conversation`, `cause`, `trigger`, `input`, `cache_read`, `cache_created`, `output`, `gap_min` for an idle gap, and `trigger_id` when there is one
  - **Trigger** (094841): what started the turn that made the call, in milo's words for the shared ones (see `trigger` in "The usage log" of fx-microloop's `docs/technical-design.md`)
    - `human`: a line with no origin
    - `mail`: a nudge, or mail found waiting when a turn ended; `trigger_id` is the nudge's first mail id
    - `schedule`: a reminder's line; `trigger_id` is the reminder's id
    - `agent`: a task from the agent's starter
    - `harness`: any other origin (a resume note, a carry-on)
    - `limit-retry`: an empty line with an origin, the harness resending a turn a usage limit cut
    - `outside-turn`: a call with no turn (an idle, install or switch compaction)
    - a compaction inside a turn, the cold gate's included, carries the turn's trigger
  - **Cause:** `compaction` (the call that wrote a summary), `after-compaction` (the first call after one), `first` (no `cache.json`: a new agent or after a clear), `idle-gap` (the call's request went out a cache lifetime or more after the last one, also inside a turn), else `normal`
  - **The request time** is the event's arrival less its `latency_ms`, else the turn's send time (`cold::predict` keeps it)
  - **The compaction call** is no `usage` event: the compaction record carries its figures, and `usage_line::on_compaction` logs its line
  - **Sum `usage` lines only:** every call is exactly one, so the report never adds the `compacted` line's `usage` (the same figures)
  - **Read it with** `start-cache` and `cold-check`, which keep the reasons; this line adds only the numbers and the tag
- **Checked afterwards:** the first request of a turn logs `cold-check` (session log) with what was predicted (`cold` or `warm`, and why), the account, whether the account and the prompt's hash matched, the ages, the tokens read and cached, and what came (`warm` when at least half of the input was read from the cache). It is reliable on the API cores and for a claude-core turn of one call: the claude core reports one `usage` per turn, for the turn's last request, which is warm after a first call; `cold-gate` and `cold-clear` log the choice and the clear
- **The settings,** in `[agent.context]` (or a user's or microspace's):
  - `cold-resume-min-tokens`: the smallest context the gate asks about; default `idle-compact-min-tokens` (100000). A provider, model or shorthand table may set its own, like `idle-compact-min-tokens`
  - `cold-resume-unattended = "ask"`: `"ask"`, `"compact"` or `"send"`, as above


### Stopped by a usage limit

When a core's turn ends because a usage limit rejected it (the claude subscription's five-hour or weekly window, a provider's credit or spending cap), the agent is **limited**: it stops asking, keeps what it was doing, and waits for the limit to lift. The cut turn stays resendable. The window and the credit forms are told apart by what the core reports (mitp 6.6.0, `limits.md`); a core that says nothing about a limit leaves the turn an ordinary failure.

- **The state:** `limited.json` in the agent's directory holds the limit's key, when it was first seen, the cut turn's first line and where it came from, how many tool calls it made, and whether the beacon went. A restart reads it back: the agent is still limited, and no second beacon is sent. FXMacroscope and the phone learn of it from the `limit` event ([protocol.md](protocol.md)); the terminal shows a notice, `[stopped by a usage limit (Claude 5-hour window, until 18:20+08:00): a line you type, or mail, is the probe; any other line the harness sends is held until it lifts]`
- **A switch of account releases it:** the limit keeps the Claude account it was met on, and holds only while that account is the active one
  - a start on another account doesn't restore it (below)
  - a line the harness sends is not held once the account has moved (a switch while the agent is idle); that line's turn lifts the limit as it starts
- **The limit's key:** a window is its source (or provider), window name and `resets_at`; credit and a cap are their kind and provider. The same key rejected again (a probe, a retry, a restart) is the same limit: nothing new is announced and no beacon is sent. A new window is a new limit, and so is the same key on another account (its own beacon, and the account it now holds at)
- **While limited:**
  - a line the harness sends (a resume note, a task from the agent that started this one: each carries its origin) is **held**: the prompt is asked again, and the line is sent, in order, after the cut turn's resend once the limit lifts
  - a mail nudge is not held: it wakes the agent like any other mail and is a probe too. If the limit still holds, the first request is refused and the agent is limited again under the same key (no new beacon); if it has lifted, the agent carries on
  - a line you type goes through and is the **probe**: if the limit rejects it again it is the same limit, with no new beacon; a bare Enter resends the cut turn
  - the one empty line from the harness that a macro harness sends to probe goes through too; every other harness line stays held
  - a limit whose figure is past its `resets_at` counts as not rejected, so nothing is held then
  - idle compaction is off
- **An empty line resends the cut turn** (a bare Enter, the macro harness's try, MICA's own retry):
  - the core resends it when it can (a live core since micl 1.101.2)
  - else MICA submits the cut turn's line again (a fresh core after a restart, or an older core); the record then holds the line twice
  - MICA submits it when the account moved, the reset passed, no reset is known, or you pressed Enter
  - else the harness's empty line sends nothing, and a notice says the limit still holds; an empty harness line never goes nowhere without a word
- **Lifting:** the first turn that ends answered (or yields) deletes `limited.json` and sends the bare `limit` event; the notice `[the usage limit has lifted]` says so. A resumed turn meets the cold-resume gate like any other
- **Lifting by a switch of account:** a turn that starts on another Claude account than the limit's lifts it at once, before the request goes, however that turn ends
  - it deletes `limited.json` and sends the bare `limit` event
  - the notice `[the account switched to B: the usage limit on account A no longer holds]` says so; the session log has `limit-lifted` with `"by": "account-switch"`
  - a limit on the new account comes back with that turn's `turn_end`, as a new limit
- **Lifting by a move off the limit's provider:** `/provider`, `/model` or `/tier`, typed or sent by another agent, that leaves the agent off the limit's provider lifts it at once (docs/agent-command.md)
  - the notice `[moved to P: the usage limit (...) no longer holds]` says so; the session log has `limit-lifted` with `"by": "provider-move"`
  - nothing is resent: the move starts no turn
  - the held lines wait for the next line from the prompt that isn't a sent command (`limited::release_waits`), so a sent move wakes no stopped or away agent
  - a new limit clears that wait: it belongs to the lift that set it
- **A start on another account lifts it too:** a start (a switch of agent is one, in a new MICA), or a `replay`, finds the limit's account is not the active one, and lifts it the same way
  - the bare `limit` event goes even though nothing was announced before, so a macro harness holding the agent lets it go
  - the cut turn is kept, and the first idle prompt submits it once, with its origin, with or without a macro harness
  - mail and a carry-on go first, as at any prompt; a line from the prompt first (typed, or sent) wins, and the cut turn is not resent
  - it waits for a turn: until a line starts one (the macro harness's probe after a switch, mail, a typed line), the agent still shows the old limit
- **With no macro harness attached,** MICA resends the cut turn itself at the limit's `resets_at` plus a minute, once per limit, as a harness-started line (the cold-resume setting for those applies). A limit with no reset (credit, a cap) waits for a typed line or a bare Enter. With a macro harness attached it owns the resume, and MICA's timer stays off
- **The beacon:** MICA mails one notice itself, with no model, when the agent enters the state: `fx-macromail send --auto beacon`, run as its own subprocess. It goes to the agent's starter (the `[started by:]` address), else the macrospace's coordinator, and to nobody when that would be the agent itself (the session log carries the facts then). One subject and one body: the subject `limit: miha/engineer stopped (Claude 5-hour window, until 18:20+08:00)`, and a body of the limit (`the Claude subscription's 5-hour window, rejected at 14:07:54+08:00; resets 18:20+08:00`, or `the anthropic-opus provider's credit balance is too low`), what it was doing (the first line, where it came from, and the tool calls made before the cut), and what happens next (resumes by itself at the reset, or waits for Try now or a typed line). Windows read `five_hour` as `5-hour window`, `seven_day` as `7-day window` and any other by its name. A starter's address that is gone is tried by its plain code; an `fx-macromail` that lacks `--auto` is run again without it. The session log has `limit`, `limit-again`, `limit-retry`, `limit-resubmit`, `limit-lifted` and `beacon` (with the whole body)
  - **A time limit:** entering the state waits for the send up to 30 seconds per address; a send still running then is killed and the plain code is tried
  - **A limit on an account already left:** lifted at once, with no notice and no beacon; its cut turn is resent


### Workers

Only a shell is a worker (fx-agents-arch's `2026-12-01-only-shells-are-workers-design.md`; mitp 7.15.0 deprecates the rest). The macro harness makes a shell's worker; MICA makes none.

- **MICA's own steps are not workers:** idle compaction, the cold check, the beacon, the limit wait and MICA's own resend are logged in the session log as before, and reported nowhere else
- **A y/N is not a worker:** while an unsandboxed `run-shell` waits for approval, the agent shows Needs approval; the y/N itself is unchanged, and makes no worker
- **A compaction shows as a step, not a worker:** while any compaction runs, MICA's `title` carries the step `compacting` (mitp 7.15.0), and the viewers show the agent as Compacting
  - it covers the idle compaction, the cold gate's Compact first, `/context-compact`, and one the core starts in a turn
  - the core's own lines say when an in-turn one opens and closes (`Compacting...`, then `[compacted: ...]` or a failure); the step also ends with the core's `compacted` record, and at the latest when the request ends
  - the next `title` without a step clears it (`cores/compacting.rs`)
- **An idle compaction due after a limit arrived is skipped,** not tried and rejected by the core; the session log records it as `idle-compact-skipped`


### Usage limits

The claude core reports the subscription's usage limits as it goes (the five-hour and weekly windows). MICA shows them to the front ends, and saves the newest for the whole account, so any agent can see a limit coming before it stalls on one:

- **The file:** `$(user-state)/usage-limits.json`, one entry per source, the active Claude account's ("Claude accounts" below); every MICA on the account writes it, and the newer figures always win
  - **Figures with no status** (the usage endpoint's, windows only) are merged in, not swapped in
  - the entry's status, reset and limiting window stay while that reset is ahead, and so does its overage
  - each window keeps its status while its own reset is ahead
  - so a fetch doesn't wipe a `rejected` before its reset
  - the figure as it went into the file is the one kept and sent on to the front ends and the hub; one that didn't go in (newer figures held) is sent on as it came
- **`fx-microharness --usage`** prints them, for agents and you alike; it needs no microspace:

  ```
  claude-subscription: allowed, seen 06:12:05+11:00 (2 min ago)
    5-hour   42%  resets 07:10+11:00
    weekly   18%  resets Fri 13:00+11:00
  ```

  - **Times** are local, with the offset: the time alone today, with the weekday within the week, else with the date
  - **A passed reset** reads `reset since …`, with no percentage: the figure is out of date; the 5-hour window's reads `free since …`, the moment a new window could start
  - **A limited account** says which window limits it, and the overage when it's reported
  - **Extra usage** follows the windows when the active account's spend file exists (the claude core's login keeps one per account: `$(user-state)/usage-spend.json` is `default`'s, `usage-spend-NAME.json` each other account's, and a switch never renames them): `extra usage: US$5.41 of US$20.00 this month (US$14.59 left); balance unknown; as of 14:05+08:00`. It says `off` when extra usage is off, `no cap` with no monthly cap, `over by …` past it, `limit reached`, the prepaid balance when the account reports one (else `balance unknown`), and a failed fetch beside the older figures; the time is local, with the offset
  - **`--usage --json`** prints the usage-limits file as it is
  - **No figures yet** says so: only the claude core reports them, after its first request
- **A failed save** warns once a session, and stops nothing
- **Extra usage spend** (`usage-spend` events) is kept and forwarded like the limits: the newest of each source, sent again to a watcher that attaches late, never part of the conversation. MICA does not save it: the file is the claude core's login's


### Claude accounts

One machine can hold several Claude Code accounts (a personal and a work subscription, say), and the whole suite follows the one that is active. The account commands run outside the sandbox, need no microspace and have no slash form: an agent never changes the account.

- **`fx-microharness --add-claude-account NAME`** signs in to another account: it makes the account's own config directory (`~/.claude-NAME`), shares the sessions of `~/.claude` with it (its `projects` is a link to that one), runs `claude auth login` there and waits for you to finish in the browser. The first add also records the account that is in use as the base account. It records nothing, and removes a directory it made, when the sign-in fails or is cancelled, leaves no credentials, or is another account's email; when the sign-in itself worked but the record is then refused, it names the keychain item the sign-in left, for you to remove. A ^C or a SIGTERM while it waits cancels the sign-in and stops `claude auth login` and everything it started. It does not switch
- **`fx-microharness --claude-account NAME`** makes it the active account: every agent moves to it as its next turn begins, and the usage figures move with it. It says when the account's last figures are rejected with a reset still ahead (`work is limited until …; agents stay held`); otherwise agents held at a usage limit carry on
- **`switched_at`:** every switch writes the time to the accounts record, and so does a re-run on the active account (which changes nothing else and still says "already the active account"); the macro harness reads it as "check the held agents again now"
- **The base account** is `~/.claude`'s, the one Claude Code starts with (backlog 123640):
  - it is shown as `anthropic1`, and typed as `anthropic1`, `anthropic` or `default` (fx-agents-arch's `2026-12-03-distinct-account-provider-names-design.md`)
  - the record, the usage files and the wire (`provider-changed.account`, `limit.account`) keep `default`, which maha matches against the record (fx-microprotocol's `claude_accounts::shown` and its inverse `stored` translate)
  - those three names are reserved (`claude_accounts::is_reserved`): no other account may take one
  - an account recorded under a reserved name before this can't be reached any more: `--claude-accounts` notes it, and the fix is to remove it with an older miha
- **A limit always names its account:** a Claude subscription limit carries `account` (a lone `default` included, which the status line leaves out), and the session log's `limit` entry logs it
- **`/claude-account [NAME]`** is the same from any transcript: bare, it lists the accounts as `--claude-accounts` does; with a name it makes that account active, with the switch's own words (`claude_account::slash_lines`), so a limited account says `work is limited until …; agents stay held` here too. The agent's call of it needs the human's y/N like any unsafe slash command
- **`fx-microharness --claude-accounts [--json]`** lists them under the line `Claude Code accounts:`, `anthropic1` first and the active one marked `*`, each with its email and its last figures; `--json` prints `{"active": …, "accounts": [{"name", "dir", "email", "active", "usage": […]}]}`, with `anthropic1` for the base account's name
- **`fx-microharness --remove-claude-account NAME`** forgets an account and deletes its directory (the link goes, the shared sessions stay) and its figures. When the account's `projects` is a real folder, not the link, that folder holds the account's own sessions, so the directory is left as it is and it says so. It refuses the base account and the active account, and says which Keychain item to remove, since the sign-in stays there
- **Names** are lowercase letters, digits and hyphens, up to 32 characters, and not a reserved name (`anthropic1`, `anthropic` or `default`)
- **The record** is `$(user-state)/claude-accounts.json` (fx-microprotocol's `docs/claude-accounts.md` defines it). Only these commands write it, atomically and under one lock; one that finds it damaged changes nothing and says so. With no record, `default` alone is active. Tools can read it, so an agent's tools can see the accounts' emails; they can't write it, and the accounts' config directories (`~/.claude-NAME/`, with their sign-ins) and the keychain are closed to them
- **Each window** reads the same in `--usage`'s other accounts and `/claude-account` (one formatter, `limits::report::summary`): `5-hour limited until 15:10+08:00`, `5-hour 24% · resets 23:40+08:00` or `5-hour free since 15:10+08:00`. A window is never dropped once reset (`weekly reset since …`), and an account with no 5-hour window (`anthropic1`) shows its weekly row alone
- **The figures** of the active account are in `usage-limits.json`, each other account's in `usage-limits-NAME.json`, so a switch renames the files and `--usage` shows the active account's, then the others' last figures with their age. MICA writes them under the same lock, tagged with the account they are for. With the record damaged, a figure goes by the record's own `active` entry when that still reads (the active account's to `usage-limits.json`, another's to its own file); when it doesn't, the figure is dropped with one warning, never guessed into a file
- **The start-window request** ("Starting the next window") runs `claude` under the active account's config directory
- **The status line names the active account:** the front ends get its name with the provider (`provider-changed`'s `account`), the name alone, never the email; `default` is named only when more than one account is recorded; after a switch it changes as the next turn begins


### Starting the next window

The subscription's 5-hour window starts at the first request after the last one reset. `fx-microharness --start-window` opens one as soon as the last has reset, so the window's end falls where you want it. It is one shot, safe to run as often as you like, and it needs no microspace:

- **It does nothing** unless all three hold, and says why in one line:
  - `start-window` is on (`start-window: turned off ([usage] start-window)`)
  - the 5-hour `resets_at` in `usage-limits.json` has passed, or the file has no figures (otherwise `start-window: a window is open until 22:20+11:00`)
  - the local time is inside `start-window-hours` (otherwise `start-window: outside the hours (07:00-23:00)`)
- **Otherwise** it sends the smallest request through Claude Code (a one-word prompt, the cheapest model, no tools, no session kept, outside the sandbox), saves the rate-limit figures that come back as a claude-core session does, and says `start-window: opened a window: it resets …`
- **The exit code** is 0 in every case but a real failure (no `claude`, not logged in, no figures back, the figures unsavable), which prints `start-window: failed: …` and exits 1
- **The settings** are in `[usage]`, in the user's `microspace.local.toml`: `start-window` (default off) and `start-window-hours` (default `07:00-23:00`, local time; the first end is included, the second is not; `22:00-06:00` wraps over midnight)
- **Calling it** is for a scheduler's job, such as FXMacroscope's; MICA ships no job of its own
