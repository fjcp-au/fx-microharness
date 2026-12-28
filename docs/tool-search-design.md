# Load tools on demand: design

Status: design approved by the user (decisions at the end, 2026-11-19); step 1 (the live probe and the measurement) is done and its results are below. Step 5 (miha: the config keys, the shipped core asset, the marking in `model_tools`, `mcp_tool`'s mapping) is implemented; the key names there are hyphenated, like the rest of the config. Step 7 (the after measurement) is done and its results are below. Backlog item `20261107051620`, section "Load tools on demand".


## Why

- **The problem:** the micro core (milo) sends every tool's full definition on every request. Measured 2026-11-19: 23.8k of the 50.4k characters of the fixed prefix are tool definitions, about 230 tokens a tool.
- **It grows:** MCP servers (`[mcp.servers]`) add their tools to the same list, so one server with dozens of tools doubles the prefix. Accuracy also falls as the list passes a few dozen tools.
- **The claude core (micl) already has a way out:** Claude Code defers MCP tools behind its own tool search. micl turns that off today (`alwaysLoad: true` on the `mica` server in the generated MCP config), so it pays the same prefix.
- **The goal:** a small core set is always loaded; everything else is deferred, shown to the model as a catalogue (name plus a one-line "when"), and loaded by the model when it needs it. The cached prefix stays stable.


## How tools reach the model today

- `tools::dispatch::model_tools()` builds the list in a fixed order, most to least stable: config builtins (`builtins.json`), the toolbox's shipped scripts, safe scripts, reported scripts, curated unsafe scripts, then the file and shell tools and the MCP tools (`<server>__<tool>`) last.
- `toolhost::push_tools()` sends that list to the toolbox (mito) at the start of every turn. mito compares the bytes with the last list and, on a change, sends `notifications/tools/list_changed`.
- Both cores read the list over the toolbox's MCP socket (`tools/list`). micl goes through nanomcp to Claude Code.
- milo's `mcp::tools()` converts each MCP tool to the OpenAI shape and **drops every field but name, description and schema**. It runs on every model call (`turn.rs`) and in compaction.
- milo's `api.rs::request_body` has two branches. `anthropic-messages` maps a tool to `{name, description, input_schema}` and puts its only cache breakpoint on the last message block. Everything else sends the OpenAI chat body with `tools` verbatim.
- `thinking_prefix(system, tools)` (an FNV-1a hash of both) is stored with each assistant turn. When it changes, earlier thinking blocks are dropped. Any design must keep it stable.


## Decision for Anthropic providers

**Use the API's own deferral (`defer_loading`) with a client-side search that returns `tool_reference` blocks.**

- **Request shape:** each deferred tool is sent in `tools` with `defer_loading: true`; the API leaves it out of the cached prefix. A client tool, `find-tools`, is not deferred. **No beta header is needed** (probed live, see "Probe results"): `defer_loading` and `tool_reference` work on a plain request.
- **Discovery:** `find-tools` runs in milo, ranks the deferred tools, and returns a `tool_result` whose content is **only** `tool_reference` blocks, one per match (any text in the same result is a 400, see "Probe results"). The API expands each reference to the full definition inline, after the result, so nothing earlier in the prefix changes and the cache holds.
- **Why client-side rather than the API's search tools** (`tool_search_tool_bm25_20251119`, `tool_search_tool_regex_20251119`):
  - one search serves every provider, so one ranking, one set of tests and one description of the catalogue;
  - the server-side tool puts `server_tool_use` and result blocks into the assistant message, and milo's stored history would have to round-trip them exactly; a client tool is an ordinary `tool_use` and `tool_result`, which milo already stores;
  - the ranking can use our own "when" lines, not only the descriptions;
  - the deferral flags on the tools are the same either way, so switching to the server-side tool later is a small change.
- **Cost of the choice:** one search is a normal tool round trip for us (a model call), where the server-side tool searches inside one call. With a handful of deferred tools that is a loss, which is why deferral is applied only above a size threshold (see "When deferral applies").
- **Models and hosts:** Sonnet 4 and later, Opus 4 and later, Haiku 4.5 and later. Foundry deployments reject it and Bedrock's support is uneven. milo must fall back (see "Fallback"). The probe ran against `claude-haiku-5-5`, `claude-sonnet-5-5` and `claude-sonnet-4-5`; all accepted it.
- **Not chosen now: the inline-tools beta** (`inline-tools-2026-09-15`, `tool_addition` and `tool_removal` blocks in a mid-conversation system message). It would let a tool arrive mid-session without touching `tools`. It is beta and I could not read its page, so it is a later refinement for tools that arrive late (see "Cache behaviour").

### Probe results

Step 1 sent a few dozen real requests to the Messages API from a throw-away script (not committed; the key was read from the credentials file and never printed). What it found:

- **No beta header:** `defer_loading: true` on a tool and `tool_reference` blocks in a client `tool_result` work without `advanced-tool-use-2025-11-20`. The design sends no header. (This removes the beta dependence; the fallback stays for hosts that reject the field.)
- **The reference shape:** a `tool_result` whose `content` is a list of `{"type": "tool_reference", "tool_name": "..."}` blocks. A result of references only works; two references in one result work.
- **References only:** a `tool_result` that mixes text with references is a 400 ("Tool definitions/code execution functions cannot be mixed with other content"). So on Anthropic the `find-tools` result carries no text at all, not even the matches' `when` lines. A miss (no match) cannot use references; it returns plain text, the catalogue categories.
- **Stale or unknown references are a 400:** "Tool reference 'X' not found in available tools". This holds for a name that never existed and for a reference left in history after the tool was removed from `tools`. So the request builder must keep every referenced tool in `tools` for as long as the reference is in the history, and `find-tools` must only reference names in the current list.
- **A reference to a tool that is not deferred is accepted** (200), so a loaded tool that turns out to be core is harmless.
- **At least one tool must be undeferred:** with every tool deferred the API answers 400 ("At least one tool must have defer_loading=false. All tools cannot be deferred."). `find-tools` is never deferred, so the design already satisfies this.
- **A loaded tool stays callable** on every later turn, with no reference repeated.
- **A `tool_use` of a deferred tool in history with no reference before it is accepted**, so partial compaction that drops a `find-tools` result but keeps the later call does not break the request. After compaction a model that needs the tool searches again.
- **Size effect:** 30 filler tools of ordinary size cost 4509 input tokens loaded and 565 deferred.
- **Caching with deferral works:** with 40 large tools, loaded, the first request wrote 28045 tokens to the cache and the second read 28045; deferred, 7761 written and 7761 read. A deferred set therefore shrinks the cached prefix and still hits.
- **Not obtained:** the error text for a model that does not support the field. Retired model names answer 404 on the model name, before the field is looked at, and every current model accepted it, so the 400 or 422 for "unsupported model" could not be provoked. The fallback below keys on a 400 or 422 that names `defer_loading` or `tool_reference`, which is a guess until a real unsupported host (Foundry) is tried.


## Other providers

- **Provider-agnostic `find-tools`:** the same client tool, with the same ranking. It returns text: the matching tools' names, descriptions and schemas.
- **How the loaded tool becomes callable:** the loaded definitions are added to `tools` on the next request (arch's agreed shape). The loaded set is derived from the conversation: every tool named in a `find-tools` result still in the history. So there is no stored state, a resumed conversation reloads the same set, and compaction resets it, as on Anthropic.
- **Cache cost:** adding a tool to an OpenAI-shaped `tools` array changes the prefix once, at the load. Later requests carry the same array and cache again. OpenAI's own Responses API avoids even that (its `tool_search` tool injects loaded tools at the end of the context), but milo speaks Chat Completions here, so that is not available.
- **Alternative, for the user to choose:** a generic `call-tool(name, arguments)` proxy. `find-tools` returns the definitions as text and the model calls through the proxy. `tools` never changes, so the cache is perfect, but the model calls tools without a native schema, which lowers accuracy. Not recommended as the first step; it is a one-line fallback if growing the array proves expensive.
- **The `thinking_prefix` hash** is computed over the base list (core plus `find-tools`), not over loaded additions, so a load does not drop earlier thinking.


## The client-side tool: `find-tools`

- **Arguments:** `query` (string, required): words describing what is needed, or a tool name. Optional `limit` (default 5, the same as Anthropic's search).
- **Ranking:** BM25 over each deferred tool's name, `when` line and description, with an exact name match first. A query that is a regular expression is not supported; names and plain words are enough.
- **Result:** on Anthropic, `tool_reference` blocks only, one per match (no text: see "Probe results"). On other providers, the matches' names with their `when` lines, then the definitions, as text. No match returns the catalogue's categories as text on every provider, never an empty result.
- **Description (the catalogue):** the tool's description lists every deferred tool as `name: when`, grouped by source (shipped, global scripts, microspace scripts, each MCP server). About 20 tokens a tool, against about 230 for a full definition.
- **Where it lives:** milo implements it (it owns the request and the loaded set). It is not a toolbox tool: mito never sees it, and it is added to the list last, so a catalogue change rewrites the least.
- **micl:** Claude Code has its own search tool, so micl gets no `find-tools`. The catalogue reaches it as the MCP server's `instructions` in `initialize` (to confirm).


## Where the core set and the flags live

A tool is **always loaded** when the first of these holds, in this order, otherwise it is **deferred**:

1. the microspace's `config.toml` lists it in `[tools] defer` (forces deferral, so a microspace can shrink the shipped core);
2. it is listed in `[tools] always` (user or microspace config);
3. its script's front matter says `always: true`, or its MCP server has `always = true` in `[mcp.servers.NAME]`;
4. it is in the shipped default core (`core-tools.json`, an asset in `microharness-config`, beside `builtins.json`), which is overridable by 1 and 2.

Names in `[tools] defer` and `always` may carry `*` globs. The lists come from the merged settings, so a later tier's list replaces an earlier tier's rather than adding to it.

Shipped core (the user, 2026-11-19; fixed in step 5): `read-file`, `write-file`, `edit-file`, `read-binary`, `fetch-url`, `run-shell`, `shell-wait`, `shell-interrupt`, `ask-human`, `git-commit`, `git-switch`, `git-push`, the mail tools `mail-check`, `mail-read`, `mail-send`, `mail-reply`, `mail-archive`, `mail-keep` and `mail-recipient` (`web-search`, `mail-deliver` and `mail-mover-restart` left the core in 161916: found by tool search), and the file agents' tools by name (`file-create`, `file-duplicate`, `file-list`, `file-rename`, `file-search`; not `file-view` and `file-edit`, which are slash tools) (the other `git-*` tools were core until arch's measurement of 2026-11-27 deferred them). The measurement trimmed the design's list: the unsandboxed twins of the file and web tools are deferred, and since 3.49.0 `run-shell-unsandboxed` is gone from the list (`run-shell` takes `unsandboxed`), as are `run-slash-command`, the script runners, `render-web-page-unsandboxed` (then `browse-website-unsandboxed`), curated scripts, and MCP tools unless their server has `always`. See "Measurement" for the sizes.

Other keys:

- `[tools] defer-mode = "auto" | "always" | "never"`, default `auto`: see below. A microspace or user config sets it.
- `[tools] defer-min-chars`: the threshold for `auto`, default 8000 (set from the measurement in step 5).
- Script front matter gets `always: true` (optional) and `when:` (optional; default is the description's first sentence, clipped).
- An MCP server's tools use the description's first sentence as `when`. Per-server `when` text is not needed.

Both flags are decided by the harness (miha), which knows the config, the front matter and the MCP specs, and are sent to the cores on the tool definitions. The cores do no policy.


## When deferral applies

- **`auto` (default):** a pure function of the tool list: defer only when the deferred candidates' definitions total more than `defer-min-chars`. The total covers every deferred candidate, including tools forced by `[tools] defer`. With a few small tools, loading everything is faster (a search is a round trip), and Claude Code's own default is also threshold-based.
- **Threshold:** set from the measurement below. A small list costs a few thousand tokens, and deferral saves tokens only when the deferred definitions outweigh the catalogue plus a search round trip.
- **Stability:** the decision depends only on the list, so it changes only when the list changes, which already rewrites the prefix. It holds no hidden state.
- **`never`:** today's behaviour, exactly. **`always`:** defer every tool outside the core regardless of size.


## Wire and front-matter fields (requests for mitp and mito)

For arch to send. Names are proposals.

**mitp** (`_common/fx-microprotocol`):

- **Tool `_meta` keys** (constants in `microprotocol`, documented in `docs/mcp-client.md` and the protocol catalogue):
  - `mica/defer`: `true` on a deferred tool, absent on an always-loaded one. Absent means loaded, so a core that predates the field loads everything, as today (version skew is safe).
  - `mica/when`: the one-line "when" of a deferred tool.
- **`McpServerSpec.always: bool`** (config key `always`, default false) replaces the inert `defer` hint. `defer` stays readable and ignored for one release, so existing configs load.
- **`TrustedScript.always: bool` and `TrustedScript.when: String`**, parsed from front matter in `microprotocol-sandbox/src/scripts.rs` and exposed by `script_tool_definition` (so the definitions the harness builds carry them). The shipped scripts' front matter in the toolbox gets a `when:` line each.
- **The pushed `tools` line** (`{"type":"tools","tools":[...]}`): each tool definition may carry `defer: bool` and `when: string`. The harness writes them; `mcp_tool` in miha maps them to the `_meta` keys above. If mitp owns the definition type, the fields belong there.

**mito** (`tools/fx-microtoolbox`):

- Relay a tool's `_meta` unchanged in `tools/list`, verifying it does not strip unknown keys.
- For micl: add `_meta["anthropic/alwaysLoad"] = true` to every tool without `mica/defer`, so Claude Code keeps the core loaded and defers the rest. Tools with `mica/defer` carry no such key.
- Set `instructions` in the `initialize` result to the catalogue (names and `when` lines of the deferred tools), to confirm Claude Code puts it in the prompt.
- The byte-stability rule still holds: the same list gives the same bytes, in the same order.

**nanomcp** (`tools/fx-nanomcp`): check that `_meta` and `instructions` pass through the relay; probably no change.

**milo** (`microagent/fx-microloop`): not a wire field, but a change to what it keeps: `mcp::tools()` must keep `_meta` (the two keys), not only name, description and schema.

**micl** (`microagent/fx-microclaude`): drop `alwaysLoad: true` from the generated MCP config (`main.rs`, `spawn_claude`) so Claude Code applies its own deferral using the per-tool keys. Its test that asserts the server-level flag changes.


## Cache behaviour

- **The array is stable:** deferred tools are marked, never removed, and the order is miha's existing one. Marking does not reorder.
- **Anthropic:** deferred definitions are outside the cached prefix, so the prefix is the core, `find-tools` (with the catalogue), the system prompt and the messages. A load adds an inline expansion in the messages, not in the prefix.
- **Other providers:** one prefix change per load (above), none after.
- **What still rewrites the prefix:** a change in the core set, the catalogue, or a core tool's definition. Today every tool change does; deferral makes the catalogue the only large moving part, and it changes only when the deferred set does.
- **Tools that arrive late** (an MCP server that connects after the first request) change the deferred set and so the catalogue. Claude Code avoids that by keeping the first request's list for the whole conversation. Options, in order: accept one rewrite per arrival (as today), then later use the inline-tools beta to announce late tools in the messages. This design does the first and leaves the second to a measured need.
- **Compaction:** compaction rewrites the prefix anyway. After it the loaded set is empty (the `find-tools` results are gone) and the model searches again. That is the same on every path.
- **Thinking:** the `thinking_prefix` hash is over the base list; the stored thinking survives a load.
- **Fallback:** if the API answers 400 or 422 naming `defer_loading` or `tool_reference` (not a stale-reference error: that is a bug in the request builder), milo resends the request with every tool loaded and no `find-tools`, and keeps that for the rest of the session (the Claude Code approach). A host known to reject it (Foundry) is a provider setting that starts in that state.
- **Loaded tools and the harness's own checks:** the permission, sandbox and approval rules key on the tool's name at call time, never on whether it was loaded, so deferral does not change what a call may do.


## Measurement

- **Before:** the fixed prefix with the shipped tools only, and with an MCP server of many tools (say a GitHub server), per request: characters and tokens, as the `tokens` report already counts them.
- **After:** the same two cases with `auto` on, with and without a load.
- **How:** a small harness-side report (`tool-size`, run by hand or by a scenario test) that prints each tool's definition size and the total core, deferred and catalogue sizes, so the core set is chosen from data.
- **Expected:** the shipped-tools case roughly halves the tool bytes (the core is most of the builtins), and an MCP server's tools cost its catalogue lines, not its definitions.

### Results of step 1 (2026-11-19)

A temporary test printed the size of each tool's MCP definition (`mcp_tools()`, compact JSON, characters) in the test fixture, which holds the config builtins and the shipped scripts only. The shells tools, the toolbox's git, mail and release scripts, curated scripts and MCP tools are not in it, so the real list is larger (the earlier 23.8k figure in "Why" came from a live session). About four characters to a token.

| Tool                          | Characters |
| ----------------------------- | ---------- |
| run-slash-command             | 5304       |
| run-shell-unsandboxed         | 2093       |
| run-shell                     | 2038       |
| edit-file                     | 1449       |
| edit-file-unsandboxed         | 1358       |
| run-unsafe-script-unsandboxed | 1280       |
| run-safe-script               | 1161       |
| run-unsafe-script             | 1148       |
| run-reported-script           | 1114       |
| write-file-unsandboxed        | 936        |
| read-file-unsandboxed         | 865        |
| fetch-url-unsandboxed         | 810        |
| fetch-url                     | 778        |
| write-file                    | 776        |
| read-file                     | 765        |
| read-binary                   | 738        |
| browse-website-unsandboxed    | 703        |
| web-search                    | 686        |
| read-binary-unsandboxed       | 663        |
| web-search-unsandboxed        | 631        |
| ask-human                     | 350        |

- **Total of the fixture:** about 25.6k characters, 6.4k tokens.
- **The core, with the unsandboxed twins:** the file tools, `run-shell`, `ask-human`, `web-search` and `fetch-url` with their twins come to about 14.9k characters; without the twins of the file and web tools (keeping `run-shell-unsandboxed`), about 9.7k. The git and mail tools are on top of that in a real session.
- **What would be deferred in the fixture:** the four script runners, `run-slash-command` and `render-web-page-unsandboxed` (then `browse-website-unsandboxed`), about 10.7k characters (42%), against a catalogue of roughly 0.6k.
- **Findings that bear on the core:**
  - `run-slash-command` alone is over a fifth of the fixture and is rarely used; it is the first deferral candidate.
  - The unsandboxed twins of the file and web tools are over a third of the core. They are needed only after a sandbox refusal, so deferring them is a choice for step 5: it saves about 5.3k characters on every request and costs one search round trip after an EPERM. `run-shell-unsandboxed` is the most likely to be wanted on a refusal, so keep that one core.
  - An MCP server is the larger lever: 30 ordinary filler tools cost 4509 input tokens loaded and 565 deferred (see "Probe results").
- **Threshold:** at this scale deferral saves on the order of 2.5k tokens of the shipped list and thousands more for each MCP server, so `defer-min-chars` of 8000 (two thousand tokens of deferred candidates) is the default, as step 5 fixed it.


### Results of step 7 (2026-11-20)

Measured on 3.1.0 with the installed binary, as a JSONL session in a throw-away microspace whose provider's `api-url` pointed at a local relay that kept each request body and passed the call through to the real API. Each case is one new agent sent one short prompt, so the first request is the whole fixed prefix.

- **The tool list:** the shipped builtins and the toolbox's tools, the user tier's git, publish and install scripts, no mail tools (the throw-away space has no mailbox); the list is longer than the live session of step 1 and so the "never" figures are higher than 23.8k.
- **The MCP server:** a synthetic stdio server with 40 GitHub-like tools (create, get, list and update over ten kinds of thing), about 720 characters a definition.
- **Providers:** `anthropic-haiku` (real token counts) and, for the client-side path, the chat-completions body of `fireworks-glm-flash` and `z-ai-glm-flashx`. Neither of those accounts could be called (Fireworks suspended, z.ai out of balance), so the chat figures are characters only; the request was still built and relayed, so its body is the real one. Tokens for those are estimated at 2.8 characters a token of tool JSON, the ratio the Anthropic runs gave.
- **Characters:** compact JSON of the `tools` array, and of the whole body, as sent.

**Anthropic (`defer_loading`), first request:**

| Case                       | Tools sent | Deferred | Tool chars | Body chars | Input tokens | Cache-created tokens |
| -------------------------- | ---------- | -------- | ---------- | ---------- | ------------ | -------------------- |
| never, shipped tools       | 34         | 0        | 33636      | 52263      | 18769        | 18765                |
| auto, shipped tools        | 35         | 14       | 35932      | 54559      | 13106        | 13102                |
| never, with the MCP server | 74         | 0        | 61567      | 80194      | 28787        | 28783                |
| auto, with the MCP server  | 75         | 54       | 67374      | 86001      | 14011        | 14007                |

- **Shipped tools:** deferral takes the prefix from 18.8k to 13.1k input tokens, 5.7k fewer (30%).
- **With the MCP server:** 28.8k to 14.0k, 14.8k fewer (51%). The 40 MCP tools cost 10.0k tokens loaded and 0.9k as catalogue lines, the lines being about 67 characters each.
- **The body gets bigger, the prefix smaller:** the deferred definitions are still in the request, with `defer_loading`, and the API leaves them out of the cached prefix; `find-tools` and its catalogue add about 2.3k characters.
- **The cost of the 5.7k:** a cache write is billed per token, so each cold start and each prefix rewrite writes 5.7k fewer tokens (at the 1h TTL the write is twice the base price).
- **`never`:** no `defer_loading` field and no `find-tools` in the body, on either protocol. A byte-for-byte comparison against a 3.0.0 request was not made (the old binary is gone); the scenario goldens did not change at 3.1.0 except for the version, which covers `auto` below the threshold.

**Anthropic, with a load** (`auto`, the MCP server, "list the issues of fjcp-au/demo": the model searched, then called the tool):

| Request | Input tokens | Cache read | Cache created |
| ------- | ------------ | ---------- | ------------- |
| 1       | 14043        | 0          | 14039         |
| 2       | 15489        | 14039      | 1448          |
| 3       | 15601        | 15487      | 112           |

- **The cache held:** each request read the whole earlier prefix; loading the tool wrote 1.4k new tokens (the `find-tools` result and the loaded definition) after it, and nothing before it moved.
- **One load costs about 1.5k tokens once;** the same server loaded in full costs 14.8k more on every cold start.

**Chat bodies (client-side `find-tools`), first request, characters:**

| Case                       | Tools sent | Tool chars | Body chars | Estimated tool tokens |
| -------------------------- | ---------- | ---------- | ---------- | --------------------- |
| never, shipped tools       | 34         | 34622      | 53172      | 12.4k                 |
| auto, shipped tools        | 21         | 17765      | 36315      | 6.3k                  |
| never, with the MCP server | 74         | 63713      | 82263      | 22.8k                 |
| auto, with the MCP server  | 21         | 20436      | 38986      | 7.3k                  |

- **Shipped tools:** 16.9k characters fewer (32% of the body), about 6k tokens.
- **With the MCP server:** 43.3k characters fewer (53% of the body), about 15.5k tokens. The loaded tools join `tools` only after a `find-tools` result, so a provider that does not cache the prefix pays for them on each request after a load, which is the same as today.
- **Not measured:** the load case on a chat provider (no funded account); the scenario tests cover that branch with the scripted provider.

**What the numbers say:**

- **The threshold is fine:** the shipped tools alone defer 18.8k characters against about 2.3k of `find-tools` and catalogue, so 8000 sits well below where deferral pays, and any MCP server clears it by itself. No change.
- **The core is about right:** after deferral the core is 17.2k characters, of which `find-tools` is the largest (4.7k with the MCP catalogue, about 2.0k without), then `run-shell-unsandboxed` and `run-shell` (2.0k each), `edit-file` (1.4k) and the git tools (5.9k together, `git-restore` the largest at 0.9k).
- **Candidates, if more is wanted:** the git tools are the only sizeable always-loaded group that a session often does not use; deferring them would save about 5.9k characters (about 2k tokens) at the cost of a search before the first git call. That is the user's decision of 2026-11-19 to keep them core, so it is left as is.
- **The system prompt is now the larger lever:** it is 18.1k characters of the first request, more than the whole core (17.2k). That is not part of this design.
- **Catalogue lines:** each built-in's `when` line runs about 130 characters and each MCP tool's about 67; a built-in's could be trimmed to the MCP's length for roughly 0.9k characters, a small gain.


## Tests

- **mitp:** front-matter parsing (`always`, `when`, defaults and clipping); `McpServerSpec` round trip with `always`, and an old `defer` still loads; the protocol catalogue and its fixtures.
- **mito:** `tools/list` relays `_meta`; `anthropic/alwaysLoad` only on always-loaded tools; `instructions` carries the catalogue; the same list gives the same bytes.
- **milo:**
  - `request_body` for Anthropic: `defer_loading` on exactly the marked tools, no beta header, and `find-tools` undeferred; the `find-tools` result is references only; every name referenced in the history is in `tools`;
  - for chat bodies: `tools` holds the base list, and the loaded additions after a `find-tools` result;
  - the loaded set is rebuilt from history, and empty after compaction;
  - the ranking (name match first, `when` and description matches, a miss returns the catalogue);
  - the fallback on a 400 naming the field, kept for the session;
  - `thinking_prefix` unchanged by a load;
  - a core with no flags in the list (old harness) loads everything.
- **miha:** `model_tools` marks by the precedence rules; `auto` below and above the threshold; the config reference golden for the new keys; a scenario test with the scripted provider (the model calls `find-tools`, then the loaded tool) on both protocol branches.
- **micl:** the generated MCP config has no server-level `alwaysLoad`; an opaque-box check that a claude-init lists the core and the deferred tools as Claude Code reports them.
- **Live:** one probe against the real API (the user's key, with his say-so) for the "to confirm" list, before milo's code is written.


## Steps in order

Each step is its own commit and release, in this order; later steps depend on the earlier releases.

1. **miha, probe (done 2026-11-19):** the live check of the Anthropic details and a `tool-size` measurement. The results are in this document.
2. **mitp:** the `_meta` keys, `McpServerSpec.always`, `TrustedScript.always` and `when`, and the `tools` line fields. Documentation and the protocol catalogue. Release.
3. **mito:** `_meta` relay, `anthropic/alwaysLoad`, `instructions`. The `when:` line on each shipped script. Release.
4. **milo:** keep `_meta`; `find-tools` and its ranking; the loaded set from history; `defer_loading` in `anthropic_body` (no beta header); references-only results; keeping every referenced tool in `tools`; the chat-body additions; the fallback. Release.
5. **miha:** the config keys (`[tools]`, `[mcp.servers.NAME].always`), the shipped core asset, the precedence and `auto` in `model_tools`, `mcp_tool` mapping, the config reference, the docs. The core set is fixed here from the measurement. Release.
6. **micl (and nanomcp if needed):** drop the server-level `alwaysLoad`; the catalogue through `instructions`. Release.
7. **miha (done 2026-11-20):** the after measurement, in "Results of step 7", and a check that `defer-mode = "never"` sends no deferral field and no `find-tools`.

Steps 3 and 4 can run in parallel once step 2 is out. Until step 5, no flags are sent, so nothing changes for a user.


## Decisions (the user, 2026-11-19)

the user agreed every recommendation.

1. **MCP default:** a server's tools are deferred unless the server says `always = true`.
2. **`auto`:** deferral applies only above a size threshold, set from the measurement.
3. **Anthropic search:** our own client-side `find-tools`, returning `tool_reference` blocks.
4. **Other providers:** grow the `tools` array on a load; no `call-tool` proxy.
5. **Core set:** the file tools, `run-shell` and its twin, `ask-human`, git, mail, and also `web-search` and `fetch-url`. Step 5's measurement may trim it.
6. **The live probe:** approved (a few real requests with his Anthropic key from a throw-away script; the key is never printed or committed). Done; see "Probe results".
7. **Beta dependence:** acceptable, with the fallback to loading every tool. The probe found no beta header is needed, so the dependence is smaller than assumed.
