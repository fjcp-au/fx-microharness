# System prompt and rules design

How the system prompt is assembled: the instruction files, rules and skills, rules on demand and unchanged re-reads. Where the files may live and who may write them is [sandbox-design.md](sandbox-design.md).


## Behaviour


### Rules and skills

The model's standing instructions are yours to write, as markdown:

- **rules** --- `$(user-config)/rules/*.md`, then `$(user-config)/rules.local/*.md`, then the microspace's `rules/` and `rules.local/` (a `.local` directory is this machine's own, gitignored like `AGENTS.local.md`; a file of the same name there replaces the shared one of its level); an unscoped rule is injected into the system prompt at startup, in full; front-matter `paths:` globs scope a rule to files, and a scoped rule comes **on demand** (below); front-matter `template: true` marks a rule that is deliberately a template, to copy and fill in: it is loaded like any other, and `--check` leaves it unremarked (it remarks on a rule whose front matter is never closed, and on one whose `paths:` lists no globs, which then applies everywhere);
- **AGENTS.md** --- each level's are loaded as rules, broadest first, all optional: the user's `$(user-config)/AGENTS.md` and `AGENTS.local.md`; the macrospace's `$(macrospace-config)/AGENTS.md` and `AGENTS.local.md`, when the microspace is in one; the microspace's `$(microspace-config)/AGENTS.md`, `$/AGENTS.md` and `$(microspace-config)/AGENTS.local.md`. Each `AGENTS.local.md` is that level's own for this machine (gitignored); each file becomes its own prompt piece under a divider carrying its level (`AGENTS.md [user]`, `AGENTS.local.md [macrospace]`, `AGENTS.md [microspace]`, `AGENTS.md [microspace root]`, ...), and a file reached at two levels (a symlink) is read once;
- **memory** --- every level's, loaded after the instructions files, broadest first: each level's `MEMORY.md` (committed) and `MEMORY.local.md` (this machine only, gitignored like `AGENTS.local.md`), user, macrospace, then microspace, each whole under its own divider (`MEMORY.md [user]`, `MEMORY.local.md [microspace]`, ...), a missing one skipped with no divider. A file over 200 lines is still loaded whole, with one line under its divider asking the agent to prune it to about 200. The agent writes it of its own accord (the shipped system prompt's Memory section says what belongs: dated facts, preferences, gotchas, never instructions or work), and an edit takes effect from the next session. The shipped defaults grant read-write on both files to every microspace, so none needs a config edit; `/remember` appends to the microspace's `MEMORY.md` in the same format the agent writes (`- 2026-11-15: ...`, the local date). Agents write the microspace's unless the user names another level.
- **the microspace's `.gitignore`** --- `.microspace/.gitignore` keeps this machine's own files out of git: `/config.local.toml`, `/AGENTS.local.md`, `/MEMORY.local.md`, `/SYSTEM-PROMPT.local.md`, `/rules.local/`, `/skills.local/`, `/safe-scripts.local/`, `/unsafe-scripts.local/` and `/reported-scripts.local/` (`--init` writes them, with `/secrets/` and `/claude/`). A session start repairs an older file of the harness's: it appends the lines that are missing (never reordering or removing any), once, and says so in a notice. A `.gitignore` with none of the harness's own lines is left alone, with a warning; a microspace outside a git work tree, or one that the enclosing repository itself ignores, is left alone silently. `--check` reports any `.local` file or directory under `.microspace/` that git does not ignore.
- **the system prompt** --- `$(user-config)/SYSTEM-PROMPT.md`, installed with each release with a header naming it and the sha256 of the rest, and checked at startup like tier 1 (a warning when edited, from another release, or missing --- then the built-in copy stands in); `$(user-config)/SYSTEM-PROMPT.local.md`, if there is one, follows it, for your own additions; `--print-system-prompt` prints the shipped file; a harness run from last known good reads its own `defaults/SYSTEM-PROMPT.md` instead, and reads the user config's linked files through its own install (`config::install`);
- **skills** --- `skills/<name>/SKILL.md` directories (and `skills.local/`, loaded and ordered like `rules.local/`, a same-named skill replacing the shared one of its level) are injected as a one-line manifest (name, description, path) only; the model reads the body on demand, so skills cost nothing until triggered.

Each unscoped rule file is its own piece of the assembled prompt (`SYSTEM-PROMPT.md`, each AGENTS.md file, each unscoped rule file, the listing of the scoped ones, the skills manifest), opening under a provenance divider --- a `====` row with the file's name and source (`== SYSTEM-PROMPT.md [user]`, or `[built in]` when the file is missing; `== AGENTS.md [user]`, `== Rules on demand`, ...) --- so the model can see where each part came from; the row outranks any markdown heading inside a piece. No piece wraps several files: what the prompt's `==` rows show is exactly the files the instructions came from.


#### Every asset, every level

Rules, skills, scripts and MCP servers live at three levels, user, macrospace and microspace (the macrospace has `microspace.toml` and `microspace.local.toml` of its own); a scratch macrospace and an anonymous session load no macrospace level:

- **A name at two levels refuses the start:** for a rule, a skill, a script and an MCP server alike, naming both places (`config::clashes` for rules and skills, mitp's `load_scripts` and `mcp_servers` for the others). A `.local` file replacing its shared twin at one level is no clash (`--check` lists it), and two paths to one file count once
- **A role's names:** a start asks of the agent's own role alone ([roles.md](roles.md))
- **`fx-microharness --check-clashes [--microspace PATH]`** asks the same of a microspace (the current one by default), and of every role, one `ROOT: MESSAGE` line per refusal; exit 0 when clear, 1 when it printed any
- **Text from several levels is placed, not clashed:** the instructions files and memory come into the prompt where the recipe's include lines put them (below)
- **`--check`** prints a `Levels:` table (what each level holds, per kind of asset) and the `Prompt:` tree


#### The prompt's recipe

`SYSTEM-PROMPT.md` is a recipe: markdown with directive lines that place the rest of the prompt. A line `@include PATH` takes a file whose real path lies under a level folder, the microspace root or the macrospace root (never a secret, whatever an allow says: an include is checked against the rule chain as the toolbox reads it, first match wins, with its realpath and any link followed; a secrets folder at any depth, in any case, or a declared secret is refused, and so is a path the chain denies or no rule decides); `@parent` takes the next broader level's `SYSTEM-PROMPT.md`; `@session-notes`, `@rules`, `@rules-on-demand`, `@skills`, `@skills-manifest` and `@memory` place those pieces; `@cache-point` marks a group's last piece for the prompt cache. `missing=` and `undefined=` say what a missing file or an unknown name does. Each included file keeps its provenance divider. A recipe that does not parse falls back to the binary's own copy, with a safe-mode note at start and in `--check`. The grammar and the reasons are in fx-agents-arch's `docs/2026-11-28-prompt-includes-design.md`; the engine is `conversation/rules/recipe.rs`.

- **`$(role)`** is a whole path segment valued by the agent's role; with no role, a line with `undefined=ok` is skipped. The shipped recipe reads each level's `roles/<role>/` and `roles.local/<role>/` after the common files ([roles.md](roles.md))


##### Cache points and the order (112645)

- **`@cache-point`** marks the last piece emitted since the previous point (or the start) with `cache_point`; it has no text of its own
  - with no piece since the previous point (every file missing, every list empty) it marks nothing, so no piece carries two marks
  - a recipe holds at most 2: a third is a recipe error, shown in `--check` like the others
- **The shipped order** sets the groups of a first message; order inside a group does not matter
  - group 1, shared: the `SYSTEM-PROMPT.local.md` includes, every level's `AGENTS.md`, every level's rules and skills, then `@rules-on-demand` and `@skills-manifest`, then a point
  - group 2, role and memory: the role's `AGENTS.md`, rules and skills, then `@rules-on-demand` and `@skills-manifest` again, then every `@memory` line, then a point
  - group 3: `@session-notes`, which differs by agent
- **The split lists:** `@rules-on-demand` and `@skills-manifest` emit only what the lines since the last one of the same word gathered
  - the first keeps its id (`rules-on-demand`, `skills`); a later one adds its place (`skills:2`), in the `path` too
  - the check for a name defined at two levels still spans every line
  - only the first skills list leads with "when a situation matches a skill"
- **`prompt-components`** shows the result: each part has `hash` and, with points, `group`; `cache_points` holds the summed tokens up to each point ([instructions-pieces.md](instructions-pieces.md))
- **`prompt-cache-points`** (0 to 2, a provider key) says how many group blocks the core marks for the cache; unset, each core keeps its own default ([providers-and-models.md](providers-and-models.md))


#### Unchanged re-reads

A `read-file` that repeats an earlier one --- the same file, offset and limit --- with the same text returns a short stub instead: "unchanged since your read-file call N of this range (this is call M, sha ...): its text is above in your context". It saves the repeat's tokens without adding calls.

- **Keyed by** the resolved path and the page asked for (the selectors too: `lines`, `pattern`, `context` and `rev`); a different offset or limit reads in full (the way to see the text again)
- **Changed text reads in full:** a write, an edit or any other change to the file makes the next read differ, and that read is the one a later repeat is compared with
- **Same lifetime as rules on demand:** a compaction, a restart, a core switch or a conversation switch starts over, since the earlier text is no longer in context
- **`force: true`**, if the call carries it, gives the text anyway (the tool's schema, in fx-microprotocol, does not offer it yet)
- A failed read, and any other tool, is never stubbed


#### Rules on demand

A rule scoped by `paths:` costs nothing until the work reaches a file it applies to:

- **the prompt lists it** under `== Rules on demand`: its name, its globs and its file, so the model can read it before changing a matching file some other way (`run-shell`);
- **its text comes with a tool result**: the first `read-file`, `write-file` or `edit-file` (sandboxed or not) that succeeds on a path the globs match brings the rule's text after the tool's own output, under a `== rule NAME (applies to: GLOBS) --- PATH` divider;
- **once per context**: a rule already in context does not come again --- it is in context once a tool result carried it, or once the model read its file with `read-file` (a skill too, by reading its SKILL.md);
- **compaction clears it**: after a compaction (either core's, Claude Code's own included) the next matching call brings the rule again, and so does the first one after a restart or a core switch (a fresh core's view of the conversation does not reliably carry old tool results);
- **globs** are matched against the path relative to the microspace root, or the whole path outside it: `**` spans directories (`**/*.py` also matches `a.py`), `*` and `?` stay within one, `{a,b}` is either, a trailing `/` means everything under it.


## Implementation


### System prompt assembly

`conversation::rules` assembles the prompt once at startup: base prompt → `SYSTEM-PROMPT.local.md` → the `AGENTS.md` files (`agents_md_sources`: each level broadest first, user, macrospace, microspace, each `AGENTS.md` before its `AGENTS.local.md`, the microspace's `$/AGENTS.md` between its two, a file reached twice read once) → unscoped rules (`load_rules_from`: the user's `rules/` then `rules.local/`, then the microspace's; `overriding` drops a shared file a `.local` one of the same name replaces, and `load_skills_from` does the same for skills) → the memory files (`memory_pieces`: the microspace dotdir's `MEMORY.md` then `MEMORY.local.md`, each whole under its own divider, absent ones skipped; over `MEMORY_PRUNE_LINES` lines, a prune note is appended under that divider) → the listing of the scoped ones (`== Rules on demand`; below) → skills manifest --- and nothing that changes per release or per session, and no curated scripts (each is a tool, below: a manifest would repeat its definition, and rewrite the prompt with every script change). The prompt heads every request, so any change to it rewrites the whole cached conversation behind it: the harness version and the provider ride on the session line of the human's message instead (see the working directory, above). Skills deliberately ship only their manifest --- the model fetches a skill body with `read-file` when triggered, so adding skills costs no context until used. Every curated script is also a **tool under its own name**, synthesized from its front matter (an unsafe script's tool takes `unsandboxed`): the tool list is the primitive builtins plus one definition per curated script, ordered from the most stable to the least --- the builtins, the toolbox's shipped tier, the curated safe scripts, the curated unsafe ones --- since it heads every request and a change rewrites the cache from that point on. Script names resolve across three tiers in precedence order --- the toolbox's built-ins, the global config dotdir, the microspace dotdir --- with a name collision across tiers refusing to start; the **own-tool** names (`OWN_TOOL_NAMES` in the shared leaf --- the six built-in file/web tools) surface as tools under their own name *and* exist as the shipped curation tier. The split that remains is curation class, not implementation: the harness-native primitives (`builtins.json`, dispatched by match arms, executed inside the runner process) versus the curation tier (schemas synthesized from front matter, each executed as a sandboxed child --- the shipped six in-process via `--builtin NAME`, curated ones under Python), a single branch on `builtin` in `script_argv`. The assembled prompt is a startup constant, but the tool list is not: `tools::dispatch::model_tools` builds it every turn, but the scripts' part is read once per agent, when it starts (`script_definitions`, backlog 105619): a script added, edited or removed mid-run is runnable at once through `run-*-script`, and its own tool arrives only at the agent's next start or restart, under both cores, so a mistimed install never costs a live agent its prompt cache. Config changes apply on restart too. microloop lists its tools afresh every turn, and for the claude core the harness sends the toolbox the list unasked at the start of every turn, which tells Claude Code to re-fetch only when it really changed ([core-design.md](core-design.md#channels)).


#### Rules on demand, and what is in context

`conversation::in_context` decides when a scoped rule's text rides a tool result (behaviour: [functional-design.md](#rules-on-demand)).

**What is in context** is read off the record, not kept in a state file of its own:

- **the view**: the current segment's entries from the point this core started (`in_context::core_started`, called where `link::ensure` logs `core`). A compaction opens a new segment, which starts the view over at its first entry: its kept copies are in context word for word, so a rule they carry still counts
- **why from the core's start, not the segment's**: a fresh core has only what its `load` gave it. microloop rebuilds the segment's messages whole, but microclaude seeds a new Claude Code session with the conversation as text, tool results clipped to 500 characters, so a rule attached before a restart is gone from its context. Counting from the core's start is right under both; at worst a rule comes once more after a restart under microloop
- **in the view**, a rule counts when a `tool_result` carries its divider (`== rule NAME (applies to: ...) --- PATH`, the path read back), or when a `read-file` call (sandboxed or not; an old history's `read-file-unsandboxed` counts too) on its file got a result that is not an error; a skill counts on a read of its SKILL.md. Retracted entries do not count
- **this session's own marks**: the calls of the batch running now are not recorded until their results go back, so each attachment (and each read of a rule or skill file) is also marked in memory, cleared with the view
- Claude Code's own compactions reach the harness as microclaude's `compacted` (kept 0), so they open a segment like microloop's

**`edit-file`'s `anchor`:** `tools::edit_file` forwards the single form's `anchor` to the toolbox only when the model gave one (not null, not empty: a toolbox that predates `anchor` refuses `anchor: ""` on every edit); the per-edit `anchor` inside `edits` goes through raw. Every core's `edit-file` call, the Claude core's `mcp__mica__edit-file` too (its `tool_use` becomes a `tool-call` with the arguments untouched), reaches this one dispatch. The model learns of `anchor` from the toolbox's schema (mitp's), so the toolbox that has it must be installed with or before the prompt that tells the model to use it

**The attachment** happens in `link::serve_call`, after the tool ran and only for a result that is ok (not an error, not declined):

- for `read-file`, `write-file` and `edit-file`, sandboxed or not, the `path` argument is resolved as the toolbox resolves it (`~` expanded; a relative path under the conversation's working directory; symlinks resolved)
- each scoped rule whose globs match it (relative to the microspace root, else the whole path) and is not in context is appended under its divider (`rules::framed`), marked, and logged (`rule-attached`)
- the rule files are re-read per call, so an edited rule's next attachment has its new text; the prompt's listing is a startup constant like the rest of the prompt
- the attachment follows the toolbox's own truncation (it cuts the tool's output, never the rule)


#### The base prompt

`config::prompt_file` owns it, as `config::tiers` owns tier 1: the source file is `assets/SYSTEM-PROMPT.md`, `include_str`'d as `SHIPPED`; `shipped_file` heads it with `<!-- fx-microharness VERSION shipped system prompt, sha256 HASH --- do not edit: put changes in SYSTEM-PROMPT.local.md -->` for `--init user`, `--print-system-prompt` and the release archive, which installs it as `$(user-config)/SYSTEM-PROMPT.md`. `load` reads the installed file and `check` sorts it into `Current`, `Missing` (the embedded copy stands in), `Stale` (another release's, unedited) or `Edited` (body or header changed; the file is used as it is); `warning` words the startup and `--check` line. The first divider says where the base came from: `SYSTEM-PROMPT.md [user]`, or `[built in]` when the file is missing
