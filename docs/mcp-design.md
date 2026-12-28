# MCP and Chrome design

MCP servers, loading tools on demand (tool search), and the Chrome tools. The built-in tools are [tools-design.md](tools-design.md); the tool search's own design is [tool-search-design.md](tool-search-design.md).


## Behaviour


### MCP servers

The agent can use the tools of MCP servers (Model Context Protocol) as well as its own. The toolbox hosts the connections (the design is fx-microtoolbox's `docs/mcp-client-design.md`, the wire fx-microprotocol's `docs/mcp-client.md`); the harness owns what you mean by them: which servers, their credentials, what the model is shown, and what you are asked.

- **Configured under `[mcp.servers.NAME]`** in the config tiers: a stdio server (`command`, `args`, `cwd`, `env`, `env-from`) or an HTTP one (`url`, `headers`, `headers-from`), with `trust`, `approval`, `tools` (names or globs to offer), `always` (load this server's tools up front instead of on demand, see "Loading tools on demand"), `enabled`, and `[mcp.servers.NAME.toolbox] rules` (extra sandbox rules for that server's process only)
- **The user's tiers define servers; a space tier may only tighten them.** A server defined in the user's tiers is honoured. A space tier (the microspace's `config.toml`, a cloned repository) may switch a server on or off, narrow its `tools`, set `always` and raise `approval` to `call`; any other key there is ignored with a warning, so a repository cannot start a program or lower a gate
- **Secrets stay out of the config.** `env-from` and `headers-from` name a table of `credentials.toml` (`credentials/github`, whose `api-key` is the value); a literal secret in `env` or `headers` is refused. The model never sees one, and neither do the banners, the log or the conversation. A server whose credential is missing is left out, with a notice naming it
  - **For example:** `headers-from = { "Api-Key" = "credentials/newrelic" }` sends the `api-key` of `[newrelic]` in `credentials.toml` as the `Api-Key` header
  - **A secret-looking name in `env` or `headers`** (`Api-Key`, `Authorization`, `NR_API_KEY`) loads only when its value is wholly `${NAME}`, or a scheme (`Bearer `, `Basic `, `Token `, `Bot `, `ApiKey `, `Api-Key `) and then wholly `${NAME}`
  - **A literal around a reference** (`sk-live-abc ${X}`, `${X}abc`) is refused
- **A stdio server runs in the sandbox** by default: the same seatbelt as `run-shell`, with the server's own rules added. `trust = "host"` runs it with no sandbox; it starts with a loud warning, and every call asks you
- **The tools are the model's, last in its list,** named `<server>__<tool>` (a character a name can't hold becomes `_`; a tool whose name is too long, or already taken, is left out with a notice, once: the toolbox's own and the harness's names always win). A tool list that changes (a server added or changed a tool) says so, and applies from the next turn, so a turn's list never changes under it
- **The first list waits for the servers** to connect or fail, up to a bounded time; ^C ends the wait. A server that does not start says so, with the tail of its stderr, and the session goes on without it. A server that exits during a call fails that call, and the next call to it restarts it; one that cannot be restarted is said to be down, and its calls answer that it is down
- **What it asks you:** a stdio server in the sandbox asks nothing; an HTTP or host-run server asks y/N per call, showing the arguments and the server's own hints (`readOnlyHint` and the like, marked unverified: a server's say-so is never believed). A space tier can raise a stdio server to ask too. The five-minute pass of the `5` answer does not cover MCP calls
- **The banner and the approval say which server** a call is for (`source`, on the wire's banners and approvals), so a front end can show it
- **A result** is its text; an image (PNG, JPEG, GIF or WebP) is attached for the model to see, and any other content is named as not shown. A result cut to the toolbox's cap says so. ^C cancels a call in flight; the server is told
- **A large result can go to a file:** every MCP tool gets an optional `save_to` (a path; a folder ends `/`)
  - the toolbox writes the result there, and the model gets a short note: the path, the size, the lines, the first lines
  - a relative path is under the agent's working directory, as for the built-in tools
  - a server whose tool has its own `save_to` keeps it; the harness adds none, and says so once
  - the shared rules are fx-microprotocol's `tool-surface.md`, "The `save_to` parameter"
- **MCP calls run one at a time,** and the hints are not forwarded to the cores as a reason to run them in parallel
- **A toolbox too old for MCP** (its protocol below the one MCP needs) gets no servers, with a warning


### OAuth sign-in

An HTTP server marked `auth = "oauth"` signs in with OAuth (fx-agents-arch's `2026-12-03-mcp-client-oauth-design.md`; the keys and the wire are fx-microprotocol's `docs/mcp-client.md`, "OAuth"; the code is `mcp::oauth`).

- **FXMacroscope does all of OAuth:** the sign-in, the tokens, the refresh; MICA only relays the header to the toolbox
- **At the start:** an OAuth server goes only to a toolbox that speaks the OAuth protocol (10 or more); MICA asks the harness for each one's token (`mcp-token-wanted`, reason `startup`)
- **Each `mcp-token`** goes on to the toolbox as `mcp_auth`, `null` included; MICA keeps no copy
- **At call time:** the toolbox's `unauthorized` asks again, quietly; `insufficient_scope` asks with the challenged scope, and says the server needs more permissions
- **Banners:** a server waiting for a sign-in says the user must sign in (FXMacroscope's MCP Servers, or `/mcp-login NAME`); its tools join the list once he does
- **Outside FXMacroscope:** no token can come, so each OAuth server says it needs FXMacroscope and stays out
  - **"Outside" means** the launch carried no `harness` line (`--restart-from`) and none has come since
  - It is not decided by whether the line has arrived yet: FXMacroscope hands one over at every launch, so a fresh start under it never races the line
- **`/mcp-login NAME` and `/mcp-logout NAME`** are the user's alone (human-only: no agent can start a sign-in); FXMacroscope asks him to confirm a sign-in on the Mac
- **No token in any message, banner or log:** a token is a `Secret`, whose `Debug` shows its size alone; the session log records `mcp-token` by size


### Loading tools on demand

A long tool list costs tokens on every request. The harness keeps a small core of tools always loaded and marks the rest as deferred; a core that supports it shows the model a catalogue (name and a one-line "when") and the model loads a deferred tool by searching for it. The design is `docs/tool-search-design.md`.

- **The core** is a shipped list (`core-tools.json`): the file tools, `run-shell` (which takes `unsandboxed`), `shell-wait`, `shell-interrupt`, `ask-human`, `fetch-url`, `read-binary`, `git-commit`, `git-switch` and `git-push`, the everyday mail tools, and the file agents' tools; the exact list is in `docs/tool-search-design.md`, "Shipped core". Everything else is deferred: the slash tools, the script runners, `render-web-page`, curated scripts, and MCP tools. The core tools take `unsandboxed` themselves, so there are no `-unsandboxed` twins to defer
- **Who wins,** first match first: `[tools] defer` forces a tool deferred; `[tools] always` loads it; a script's front matter `always: true`, or an MCP server's `always = true`, loads it; otherwise the shipped core decides. The names in the two lists may carry `*` globs, and a later tier's list replaces an earlier tier's
- **When it applies** is `[tools] defer-mode`: `auto` (the default) defers only when the deferred tools' definitions total more than `defer-min-chars` (default 8000), so a small list is loaded whole; `always` defers everything outside the core; `never` changes nothing, and the request is the one the harness sent before
- **The one-liner** is a script's front matter `when:`, else the first sentence of its description, clipped. An MCP tool's is the first sentence of its description
- **A tool that stays loaded** carries no marks, so with nothing deferred the tool list is byte-for-byte the old one


## Implementation


### The MCP client

The toolbox hosts the MCP connections (fx-microtoolbox's `docs/mcp-client-design.md`; the wire is `microprotocol::mcp`, control protocol 9). `mcp.rs` is the harness's side; `tools/mcp_call.rs` runs one call.

- **Config:** `[mcp]` is a table of the tier files (`tiers.rs`, `unknown_keys.rs`), read once by `mcp_config::mcp_servers` into `Config.mcp` (`McpLoad`), with the tier rule applied there: definitions from the user's tiers only, a space tier narrowing or switching. Its warnings reach the start-up notices (`warnings.mcp`)
- **Specs** (`mcp::specs`): each enabled server becomes an `McpServerSpec` with its credentials injected from `credentials.toml` (`config::credential`); a server whose credential is missing is left out, with a notice. Its `rules` are the resolved `[mcp.servers.NAME.toolbox]` rules for a sandboxed stdio server, and empty for an HTTP or host-trust one. A spec's `Debug` holds no secret
- **Connecting** (`mcp::connect`, called by `link::ensure` after the toolbox's channel is set up, once per toolbox start): `reset`, then one `mcp_servers` line, then a wait (100 ms slices, `CONNECT_WAIT` at most, ⌃C ends it) until every server has listed or failed. A toolbox whose control protocol is below `TOOLBOX_MCP_PROTOCOL` is sent nothing and a warning is shown
- **Hearing** (`mcp::handle`, on the toolbox reader's thread, so an idle session hears too): `mcp_status` (started, restarted, failed, down: a banner, with the tail of stderr for a failure), `mcp_tools` (the latest list per server, kept; a banner when the list changed since the hash the harness knew) and `mcp_result` (to the call waiting on its `id`). The state is one `Mutex` with a `Condvar`. When the toolbox exits, every waiting call is answered "down"
- **The model's list** (`dispatch::model_tools` calls `mcp::fold`): `name_tools` names the servers' tools after the harness's own (which are reserved), and the definitions go last, each with its `source`. A new list becomes the applied one only at a turn start (`toolhost::push_tools` calls `apply_pending`), so a turn's list is byte-stable; a dropped tool says so once
- **A call** (`dispatch::run_tool_with` finds a name by `mcp::lookup`, then `mcp_call::run`): the banner and narration run `with_source(ToolSource::Mcp)`, so the banner and the approval carry the server; the gate is by `mcp::approval` (`PerCall` asks, showing the arguments and `hints_text`); `mcp::call` sends `McpCall` with the control call id and polls for the result every 20 ms. ⌃C sends `McpCancel` once and waits for the `aborted` result, giving up after `CANCEL_GRACE`
- **`save_to`** (`mcp::SAVE_TO`): `definition` adds the property unless the tool has one (`has_own_save_to`, a once-only banner in `fold_with_banners`)
  - `mcp_call::run` takes it out of the arguments (`split_save_to`) before the gate, and sends it as `McpCall.save_to`; one that is not a non-empty string runs nothing
  - `absolute_save_to` makes a relative path absolute from the agent's working directory (the toolbox's own is not the agent's); one starting `/`, `~` or `$` goes as given, for the toolbox to expand
  - `output_of` passes the toolbox's note through, makes one from `McpSaved` (`saved_note`) when the text is empty, and notes the path and bytes for the audit (`audit::note_saved`, taken by `record_tool_call` into the `tool-call` entry's `saved`)
  - `link`'s `OneCall::kind` makes any call carrying a `save_to` a barrier
  - `fetch-url` and `render-web-page` pass it to the toolbox in place of `offset` and `limit` (`dispatch::page`, `tools::Page`); a window beside it is a bad argument
- **Results** (`mcp_call::output_of`): text parts joined; PNG, JPEG, GIF and WebP written to the transfer dir as `mcp-<id>.<ext>` and attached; anything else named by `dropped_content_note`; a `truncated` note; an error prefixed `error: `
- **Source on events:** `events::with_source` sets the `source` the banners and approvals of the closure carry (`ToolSource::label` for the text); `current_source` reads it
- **Tests** (`mcp/tests.rs`) capture the lines sent to the toolbox (`hooks::SENT`) and answer them by hand, through a config written to the user's tier and credentials
- **End-to-end tests** (`tests/mcp_e2e.rs` for the micro core, the last tests of `tests/cores.rs` for the claude core) run the real harness and an installed toolbox against mitp's `mcp-fixture-server`: the tools in the model's list, a text and an image result, the per-call gate and its decline, a host-trust server's notice, a server that fails to start (its stderr tail in the banner), a server that dies mid-call (that call fails, the next one restarts it), one that dies and cannot restart (the "is down" banner, a failed call, the session goes on), ^C on a slow call, and that no tool in the provider's request carries a `source` (the micro core's mitp drops it on decode; the test guards its move to a newer mitp). The claude core is a fake one that speaks the toolbox socket as nanomcp relays it (`tools/list`, `tools/call`, `notifications/cancelled`)
  - **They skip, and pass, when the pieces are missing** (`common::mcp_rig`): the fixture is `MICA_MCP_FIXTURE`, else `tmp/mcp-fixture/bin/mcp-fixture-server`, else `~/.cargo/bin/`; the toolbox is `MICA_MCP_TOOLBOX`, else the installed `~/.cargo/bin/fx-microtoolbox` (version 1.115 or later: the one built beside the tests may predate MCP)
  - **To get the fixture:** `cargo install --locked --force --root tmp/mcp-fixture --git <the fx-microprotocol repo> --tag v5.1.0 microprotocol-testkit --bin mcp-fixture-server` (mitp v5.1.0 or later; the fixture's `--ignore-eof` and `--ignore-sigterm` flags are from it)


#### Tool search (deferred tools)

The design is `docs/tool-search-design.md`; this is miha's side.

- **Config:** `[tools]` (`config/tools.rs`, read into `Config.tools`): `defer` and `always` (name lists with `*` globs, replaced per tier, matched by `microprotocol_util::mcp_policy::glob_matches`), `defer-mode` (`DeferMode`: `auto`, `always`, `never`) and `defer-min-chars` (default `DEFAULT_MIN_CHARS`, 8000). The shipped core is `assets/core-tools.json`, read once (`core_asset`, cached) and queried by `Tools::in_core`. `[mcp.servers.NAME].always` is `McpServer.always`, passed on in `McpServerSpec.always` (`mcp::spec_of`); the old `defer` hint is still read and sent, and does nothing
- **Marking** (`tools/search.rs`, `mark`): the last step of `dispatch::model_tools`, after the order and names are final, so marking never reorders. A tool is deferred when forced by `[tools] defer`; else loaded when forced by `[tools] always`, its script's `always`, or an always-server; else deferred when outside the core. Then the mode applies: `never` defers nothing, `always` all of them, `auto` all of them only when their definitions total more than `defer-min-chars` (forced ones count)
- **The fields:** a deferred tool gets `defer: true` and `when` (`tp::mcp::put_search_fields`; the script's `when`, else the description's first sentence clipped to `scripts::WHEN_MAX_CHARS`). A tool that stays loaded gets neither, and a script's own `always` and `when` are removed from every definition, so a list with nothing deferred is unchanged
- **To the cores:** the micro core's tool list goes to the provider as before (milo reads the fields and adds `find-tools`); `toolhost::mcp_tool` maps `defer` and `when` to the `_meta` keys `mica/defer` and `mica/when` (`tp::mcp::put_search_meta`) for the claude core
- **Tests:** `config/tools/tests.rs` (keys, bad values, globs, the shipped core), `tools/search/tests.rs` (modes, threshold edge, precedence, `when`), `toolhost.rs` (`_meta`), the config reference golden, and the scenarios `find_tools` and `find_tools_anthropic` (a scripted model calls `find-tools`, then a deferred tool, on each protocol branch)


### The chrome tools

The `chrome-…` tools are toolbox built-ins with no sandboxed form; `tools/chrome.rs` is their harness side (behaviour: functional-design.md).

- **Dispatch:** `dispatch::run_tool` sends a name in `microprotocol_sandbox::scripts::NO_PASS_SCRIPTS` to `tools::chrome::call`; `unsandboxed_only_refused` and `chrome_off` (from `config.toolbox.chrome_enabled`, which `chrome_config::resolve` sets) run first, so a bare name or a config-off call is refused as unknown
- **A call:** `call` states the host (`stated_host`: the URL's for an open, the `host` argument otherwise), asks `covered_by_read_pass`, emits the `CHROME` banner (Plain if covered, Stop if not), and, if not covered, prompts through `gates::approve_chrome`; the toolbox runs it by `spawn_executor` with the original arguments and the shipped script's timeout. The five-minute pass is never consulted (`pass_covers` is false for these tools)
- **Hosts:** `url_host` reads an http(s) URL as a browser does (a backslash ends the authority like `/`, the last `@` ends the userinfo, a numeric port is dropped, whitespace and control characters refuse the URL) and `host_name` keeps ASCII letters, digits, `.`, `-`, `_`, lowercased; anything else is no host, which no read pass covers and no prompt offers `r` for
- **The answers:** `gates::chrome_verdict` reads the raw answer: `y` and `5` approve with no pass, `r` approves and opens the read pass only where the prompt offered it (`read_pass_host`, from mitp's `read_pass_covers` plus a usable host: the host, or empty for `chrome-tabs`, none when not offered), anything else declines. The offer crosses the wire as `read_pass_host` on the `approve` request (`Frontend::approve`'s third argument, set by `ui/jsonl.rs`), and the front end's `r` comes back as the raw `decision` text. The read pass is `gates::CHROME_READ_PASS` (hosts, and a tabs flag), ended by `end_chrome_session`, which `gates::reset` and a successful `chrome-close` call
- **The session:** `chrome::end_session` ends the read pass and, if a call ever reached the broker, runs `fx-microtoolbox --chrome-broker --stop`; `cores::stop`, `forget_conversation` and the new-conversation restart in `cores/link.rs` call it. The broker also ends itself when its owner (the toolhost) is gone or after 30 minutes idle
- **Tests:** `tools::hooks::CHROME_GATE` stands in for the human (the raw answer, and the read pass host offered, if any), falling back to `hooks::GATE`; `Ctx::chrome_answers` scripts it
