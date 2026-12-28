# System prompt review


Arch backlog items 20261026204753 (is the calculated system prompt coherent and efficient?) and the harness part of 20261103140650 (first-turn cache writes). Reviewed on 2026-11-07, at 1.65.0 (unreleased), for this microspace and for fx-agents-arch, on both cores.


## How the prompt is put together

- `conversation::rules::build_system_prompt` joins the pieces in this order, each under its own `==` divider:
  - the built-in `system-prompt.md`
  - the AGENTS.md files: `~$$/`, then `$$/`, then `$/`
  - the rule files: `~$$/rules/`, then `$$/rules/`
  - the skills manifest
  - one scripts manifest per runner (safe, then unsafe)
- **Until this review it ended with a `System` block** naming the harness version and the provider and model.
- **The claude core** appends a line saying the tools come from the `mica` MCP server. fx-microclaude then appends its fixed working-directory note and passes the result as `--system-prompt`, with the prompt snapshot off.
- **Claude Code adds its own blocks** (`# Environment` and the like), which the harness doesn't control.
- **The tools come first in each request,** then the system prompt, then the conversation. A change to any of them rewrites the cache from that point on: micl measured about 120k tokens for each change to the system prompt.


## Sizes

Measured by assembling the pieces from disk the way `build_system_prompt` does (approximate for the scripts manifests):

| Section                       | fx-microharness (chars) | fx-agents-arch (chars) |
| ----------------------------- | ----------------------: | ---------------------: |
| `system-prompt.md` (built in) |                   9,701 |                  9,701 |
| AGENTS.md (global)            |                   5,902 |                  5,902 |
| `python-rules.md`             |                   4,188 |                  4,188 |
| Skills manifest               |                   3,746 |                  2,613 |
| Safe-scripts manifest         |                   2,301 |                  2,301 |
| AGENTS.md (local)             |                     876 |                  3,396 |
| Unsafe-scripts manifest       |                   1,003 |                    174 |
| `markdown-rules.md`           |                     845 |                    845 |
| `svg-rules.md`                |                     401 |                    401 |
| `System` block (now gone)     |                     274 |                    274 |
| **Total**                     |              **29,237** |             **29,795** |

- About 7,400 tokens in both: small next to a long conversation, so stability matters far more than size.
- **The micro core's tool list** is about 27,000 characters of pretty-printed JSON (the `tools_sent` golden), on the same order as the prompt.
- **The biggest single sections:**
  - the built-in prompt; its "Only one command per line" and path-conventions sections are the longest
  - the global AGENTS.md; its Macromail section alone is 2,216 characters
  - `python-rules.md`, which every microspace gets, including ones with no Python


## Cache stability

**Fixed in this review:**
- **The `System` block is gone** (`20ae9f9`):
  - its version changed with every release, and its provider with every `/provider` switch, each time rewriting the cached conversation
  - both now go on a session line, `[session: fx-microharness v1.65.0 (macos/aarch64), provider NAME (MODEL)]`
  - it rides on the first human message of each session, just before the `[cwd: ...]` line
  - it is sent again for another conversation, after a provider change, and after a retracted message
  - the system prompt now holds nothing that changes per release or per session, beyond the files it is assembled from
- **The tool order runs from the most stable to the least** (`e6c8e62`): the builtins, the toolbox's shipped primitives, the curated safe scripts, the curated unsafe ones. The shipped primitives used to come after the safe scripts, so adding or editing any safe script moved them all.

**What still changes the cached prefix, and why it's acceptable or whose it is:**
- **Editing any instruction file, rule, skill description or script** changes the prompt. That's inherent, but the scripts manifests double it: a script change alters both the tool list and the prompt (see the proposals).
- **Claude Code's own blocks (micl's):**
  - its `# Environment` block names the model, the platform and the OS version, and the context also gives today's date
  - if these sit in Claude Code's cached system prefix, an OS update or a new day rewrites the cache
  - micl should check where they land
- **The claude core's tool order (nano's or micl's):**
  - Claude Code shows the MCP tools sorted by name, which is stable across sessions and releases
  - a new script still lands mid-list
  - Claude Code's deferred-tool loading ("Some tools are deferred") may change what's listed between sessions; worth checking


## Coherence

**Fixed in this review** (`2ca2494`):
- **"`# System info` section below":** no such section existed (its divider was `== System`). The version now comes from the session line, and the "Your harness" bullets say so.
- **"Documentation":**
  - named two AGENTS.md files of the three it loads, and none of the rule files
  - shared its heading with the global AGENTS.md's unrelated "Documentation" section
  - now "Instructions files", listing all of them as already in the prompt
- **The Tools section** said the tools arrive in "the protocol's `tools` parameter". The claude core gets them over MCP.
- **Markdown tables:** "align all columns" and "write them naturally" read as a contradiction. They now say: align them in files; chat replies needn't be aligned.
- **The commit trailer:** the prompt said to add it, but the `git-commit` script already does.
- **The user-level config path** was written out as `~/.config/fx-microharness/config.toml`, against the prompt's own `~$$/` convention.
- **`run-shell` said "file writes only inside the microspace":** the `[toolbox]` rules decide, and this microspace allows far less than that.
- **The `run-*-script` descriptions** pointed to a "`# trusted utility scripts (...)`" section; the divider has no `#`.
- **The ship and get-latest skill descriptions** repeated their own procedure; they're trimmed to the triggers.

**Remaining:**
- **"Use `uv`" is said twice,** in the built-in prompt's "Always use `uv`" section and in `python-rules.md`'s "Running code" section. Both reach every prompt.
- **The shipped primitives' descriptions still talk about "the current working directory"** (for example, `write-file` says writes are "allowed only inside the current working directory"). Writes are confined by the `[toolbox]` rules; relative paths resolve against the conversation's working directory, the `[cwd: ...]` line.
- **A script added mid-session:** the built-in prompt says it becomes "callable under its own name and twin on the next turn". True for the micro core, which rebuilds its tool list every turn. For the claude core it depends on whether the MCP tool list is refreshed mid-session; unconfirmed.
- **The global AGENTS.md's "Always do a web search ... before giving me a response"** sits uneasily with overnight sandboxed work, and with code questions answered from the repo. A narrower wording ("for anything that changes over time") would match how it's actually followed.


## Proposals

- **Drop the per-script manifests from the prompt** (about 3,300 characters here):
  - every curated script is already a tool under its own name, with the same description and arguments
  - what the manifest adds is the `stdout` declaration and the `stdin` text; mipr can put those in the tool definition first
  - then miha keeps only the manifests' policy paragraph, and a script change stops changing the prompt
  - **done** after mipr 1.66.0: the manifests are gone, the policy paragraph too, since the `run-*-script` descriptions and each script's own tool already say it
- **Load the path-scoped rules on demand, like the skills:**
  - `python-rules.md`, `markdown-rules.md` and `svg-rules.md` say `applies to: **/*.py` etc., but they're injected into every microspace in full
  - `python-rules.md` alone costs fx-agents-arch 4,188 characters for no Python
  - a one-line manifest entry with the path and the scope would do
  - this is a design question (the model must reliably read the rule before touching a matching file), so it's for the user and arch to decide
- **Move the global AGENTS.md's Macromail section into `fx-macromail-micro-skill`** (2,216 characters, in every microspace's prompt, mailbox or not). Leave the end-of-turn check behind as a short rule for microspaces with a `.microbox/`.
- **The "About me" sections** of the global AGENTS.md (languages, operating systems, hardware, AI usage; about 2,100 characters) rarely change an answer. the user's call whether to keep them all.


## For arch to delegate

| What                                                                                                                                              | Where                                                                                           | Owner       | Why                                                                   |
| ------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------- | ----------- | --------------------------------------------------------------------- |
| "inside the current working directory" → "where the `[toolbox]` rules allow"; relative paths resolve against the conversation's working directory | `crates/microprotocol/shipped/*.frontmatter` (`write-file`, and the path arguments of the rest) | mipr        | stale since the persistent working directory                          |
| Carry a script's `stdout` declaration and `stdin` text in its tool definition                                                                     | `scripts::script_tool_definition`                                                               | mipr        | lets miha drop the per-script manifests from the prompt               |
| Then drop the per-script manifests, keeping the policy paragraph                                                                                  | `conversation::rules::scripts_entries`                                                          | miha        | removes duplication, and a script change no longer changes the prompt |
| Move the Macromail section into the skill, leaving the end-of-turn check                                                                          | global AGENTS.md, `fx-macromail-micro-skill`                                                    | misk        | 2,216 characters in every prompt                                      |
| Drop the "Running code" block bar the curated-scripts exception                                                                                   | `rules/python-rules.md`                                                                         | misk        | the built-in prompt already says it                                   |
| Narrow "Always do a web search before giving me a response"                                                                                       | global AGENTS.md                                                                                | misk        | at odds with sandboxed work and repo questions (the user to word it)     |
| Check where Claude Code's `# Environment` block and the date land, and whether they move the cache                                                | fx-microclaude                                                                                  | micl        | an OS update or a new day may rewrite the cache                       |
| Confirm the MCP tool list is stable across sessions, and whether a script added mid-session reaches Claude                                        | fx-nanomcp, fx-microclaude                                                                      | nano, micl  | the built-in prompt promises it for both cores                        |
| Decide: path-scoped rules on demand, like the skills                                                                                              | `conversation::rules`                                                                           | the user, arch | a design question (see Proposals)                                     |


## Who owns which text now (2026-11-27)

The built-in prompt keeps what only the harness knows; the rest of what it carried is in fx-microskills' rules and skills (`fx-microskills` 1.28.0), and the prompt no longer says it.

| Prompt section it was                                                                             | Now in                                                                                      | Owner      |
| ------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------- | ---------- |
| `Tools`, `Choosing the right tool for the job`, the `run-shell` command-per-line sections         | `rules/tool-policy-rules.md`                                                                | misk       |
| `Run independent work at the same time`                                                           | `skills/parallel-work`, and a pointer in `tool-policy-rules.md`                             | misk       |
| `Always use uv ...`, `Git commit attribution`                                                     | bullets in `tool-policy-rules.md`                                                           | misk       |
| `Interacting with the human`, `No counts of things in lasting prose`, `Your replies are markdown` | `rules/reply-style-rules.md`                                                                | misk       |
| `Markdown tables`                                                                                 | `rules/markdown-rules.md` (files), `reply-style-rules.md` (chat)                            | misk       |
| `After a cut-off turn`                                                                            | `skills/after-a-cut-off-turn`; the `[resumed: ...]` line names it (`resume::SKILL_POINTER`) | misk, miha |

- **Stays here:** `Your harness`, `Terminology`, `Instructions files`, `Memory`, `Conventions for paths to files and directories` (its examples shortened) and `Development sandbox`
- **The `[resumed: ...]` line** is the one place a dropped section's trigger is kept: a missed trigger there could repeat a commit or a send
