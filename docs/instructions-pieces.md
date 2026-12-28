# Instructions pieces

Covers how volatile prompt text moves to the turn context. The wire format is in fx-microprotocol (mitp 8.22.0 for the blocks, 8.23.0 for the core's claim).


## The idea

- **The system prompt is the frozen text (113149):** `assets/SYSTEM-FROZEN.md`, compiled in as `recipe::FROZEN`, byte-identical for every agent and release until it is edited by hand.
- **Everything else is a piece:** the recipe's own files (the user's `SYSTEM-PROMPT.md`, id `user:SYSTEM-PROMPT.md`), the session notes (ids `session-note:anonymous`, `:file`, `:safe-mode`, `:emergency`), instruction files, `MEMORY.md`, unscoped rules, the rules-on-demand list, the skills list.
- **The frozen text says how to read the blocks:** the turn context, the `<instructions>` block format, `diff="true"`, the re-send after a compaction.
- **The shipped `SYSTEM-PROMPT.md` does not repeat it:** its "Instructions in your turn context" section is gone, so a piece no longer says it twice.
- **`--prompt-hashes` hashes the frozen text** (`prompt_change::running`), so editing the shipped `SYSTEM-PROMPT.md` alone no longer reports a cold start.
- **A folded core still gets the whole old text:** `whole` is unchanged, so a core that cannot take blocks sees no difference.
- **The safe-mode note is the first piece:** the stable prompt stays the frozen text when the recipe is broken.
- **The deferred-tools list is a piece too (113149, miha-2):** id, level `all` and path `deferred-tools`, built by `instructions::deferred_tools_piece` with `microprotocol::mcp::catalogue` (`name: when` lines under `[server]`, built-in tools first).
- **Only a core that claims it gets the list:** the core's `ready` claims `deferred-tools` (milo-1), and the frozen text names the block, so a new milo under an old harness keeps its own list and an old milo under a new harness is sent none. Claude Code never claims it: it lists deferred tools itself.
- **The handshake is two-way (mitp `CoreConfig::deferred_tools`):** the first `configure` to milo says the piece will come; a `ready` that does not claim `deferred-tools` makes miha send `configure` again without the flag (`instructions::ready_seen`, `says_deferred`), and that core keeps the list in its description.
- **The list is the tools as marked, not as found:** `tools::search::mark` defers by config and role alone, so a search that loads a tool does not change the piece; it changes with the tool list (a new MCP server, a role's `always`), as one changed block.
- **Not in the folded prompt or `--check`:** a core that reads no blocks lists the tools its own way, and `--check` shows the recipe's pieces only.
- **A piece rides in the turn context** as `<instructions id level path>text</instructions id>`.
- **An edit to a file** changes one piece, so the prompt cache is not rewritten.


## Where the code is

- `conversation/rules/recipe.rs`: holds the frozen text, builds the pieces, and `whole` (the old single text, kept for tests and `--check`).
- `conversation/rules.rs`: `build_split` and `stable_prompt`.
- `cores/instructions.rs`: decides what each turn sends, the mid-turn re-send and the tool-result escape.
- `cores/link.rs`: attaches the pieces to each `Submit`.


## Ids, levels and paths

- **Id:** `{root}:{names joined by ':'}`, where root is `user`, `macro-config`, `micro-config`, `microspace`, `macrospace` or `path`.
- **Level:** `user`, `macrospace`, `microspace`, or `all` for a piece with no file.
- **Path:** in the `$(user-config)/`, `$(macrospace-config)/`, `$(microspace-config)/`, `$/`, `$(macrospace)/` notation.
- **No-file pieces** (skills, rules on demand) use level `all` and the list's name as the path.
- **The skills list by role** (075649): an agent with a role sees each skill from its own role's `skills/` folders (an `@skills` line with `$(role)`) in full.
  - Every other skill is named only, grouped by its folder (`in FOLDER: a, b`); the model reads `FOLDER/NAME/SKILL.md` when a name fits.
  - An agent with no role sees every skill in full, as before.
- **A removed file** is a block of the same id whose text is `REMOVED` (mitp 8.22.0 has no `removed` attribute).


## What a turn sends

- **What the conversation holds** is read from the record: the newest copy of each id in the current segment.
  - Retracted and `kept` copies are skipped.
  - After a compaction or clear nothing is held, so the whole set is sent.
- **First turn, or nothing held:** the whole set.
- **Otherwise:** only pieces that changed (compared by sha256) or are new, plus a removal block for each piece gone.
- **Every turn** writes one `instructions-dump` log line, at info, for a core that reads blocks (none for a core that reads none).
  - `mode`: `whole`, `changed`, `none` (nothing sent, the unchanged set) or `re-sent`.
  - `sent` and `bytes`: the files sent and their total size.
  - `held` and `held_bytes`: the files left out as unchanged and their total size.
  - `files`: the ids sent, only when `sent` is above zero.
  - The `re-sent` line (a compaction in the turn) carries `mode`, `files` and `bytes`.
  - A held or lost re-send has its own line: `instructions-resend-held`, `instructions-resend-lost`.
- **When the whole set goes out** (the first turn, and after a compaction or a clear) one `prompt-components` line follows, at info (075649).
  - It sizes the fixed prompt, in estimated tokens at 3.2 characters each (no tokenizer is at hand).
  - `system`: the stable system prompt.
  - `files` and `parts`: the instruction pieces (files, memory, rules and the rule and skill lists), each with its id, largest first.
    - `hash`: `instructions_diff::text_hash` of the piece's text, the hash a diff block's `from` and `to` carry (233631).
    - `group`: 1, 2 or 3 from the recipe's `@cache-point` lines; left out when the recipe has none.
  - `system_hash`: the same hash of the stable system prompt.
  - `cache_points`: the summed tokens up to and including each marked piece; left out when the recipe has none.
  - Two agents with the same `system_hash` and `tools_core.hash`, and a part whose `hash` differs, show the group whose match ended and the piece that ended it.
  - `tools_core` and `tools_deferred`: the tools the model sees in full (`tools_core.hash` is the hash of their definitions as sent), and the one-line catalogue of the deferred ones, each with a count (`tool_budget::measure`); `tools_core` also lists each tool's tokens, largest first (`fx-microharness --tool-budget` prints the same).
  - `total`: the sum.
- **The first model call after that** logs one `prompt-frame` line, at info (161914, `cores/prompt_frame.rs`).
  - `reported_input`: the input tokens the provider reported for that call (the core's first `usage`, one per call).
  - `estimated_total`: the `prompt-components` total.
  - `difference`: reported less estimated, the frame around the parts.
  - `fresh`: true when only the human's lines came before (a new agent, or after a clear).
  - Only a fresh line's difference is the frame alone: after a compaction or on a resume the input also holds the summary or the history.
- **Compaction in a turn:** the whole set is re-sent after the next tool result that is not an error and carries no attachment, under `[harness: instructions re-sent ...]`.
  - A result that can't carry it is passed over, and the set waits for the next one (`instructions-resend-held`, info, with `tool` and `why`).
  - The re-sent set counts as held only once the core reports the result back with the line in it.
  - It stays held until the context ends (a compaction, a clear, or an emergency mark), so the next turn does not dump it again.
  - A result that came back without the line (a core cut it) logs `instructions-resend-lost` (warn, with `tool`, `call_id` and `chars`), and the next turn sends the whole set.
  - The context is named by its opening entry's seq and a hash of its line.
  - The seq alone is not enough: every segment's record starts again at seq 1 (002012).
  - A copy a later turn carried wins over the re-sent one.
  - Right after a compaction between turns nothing is held, so a file edited since goes in the whole set with no notice.
- **Placement:** the blocks always ride in the turn's context, never at the front of a cold start.
- **Cost:** each turn rebuilds the recipe and reads the segment's record.
  - That is cheap beside a model call.
- **A notice:** a dump that is not the first and carries a file shows the user `[instruction and memory files changed ...]`, naming the paths.
  - The audit log gets a `config` entry, `event: instructions-changed`, with the same paths.
  - It does the job of the startup line for an edit made while agents run.


## The diff (081940)

- **What:** a changed file goes as a unified diff of the text the conversation holds, not whole
  - the block is `<instructions id=... diff="true" from="H1" to="H2">`; `from` and `to` are `text_hash` (mitp) of the held text and the new one
  - a changed file, as a diff or whole, also carries `changed="A, B"`: the sections that changed, from mitp's `changed_sections` (002013); a first send has none, and the `instructions-sent` log line shows it
- **What the conversation holds** is read from the record, as for a whole copy: the newest whole copy of a key, then each saved diff applied in order (`apply_diff`)
  - so the record advances only with a saved entry: a cut-off or retracted turn leaves it where it was, and the next diff is made against the text before it
  - a compaction or a clear opens a segment with nothing held, so every key goes whole
- **A key goes whole when:**
  - no copy of it is held (`no-copy`), or its last copy is a removal (`after-removal`)
  - the core does not claim `instructions-diff` in its `ready` (`core-reads-no-diff`)
  - it is a list, the skills or the rules on demand (`list`), or a rule file (`rule`)
  - it has had `instructions-diff-cap` diffs since its last whole copy (`cap`; default 5; 0 sends no diffs)
  - its diff is longer than `instructions-diff-max-ratio` of the new text (`big-change`; default 0.5)
  - a removal block is always the removal text (`removal`)
- **A saved diff that does not apply** (a lost or edited entry) drops its key from what is held: the next dump sends it whole, and the log has `instructions-chain-broken`
- **The log:** one `instructions-sent` line per key sent: `id`, `form` (`whole` or `diff`), `bytes` and `why_whole`; the `instructions-dump` line stays, with the bytes of the whole dump
- **The seed:** the Claude core builds a key's newest text from the chain itself (micl-2); mitp's `docs/instructions-in-prompt.md` says how
- **Needs:** micl-2 installed first, or its seed would hold a diff with no base: miha sends a diff only to a core that claims `instructions-diff`


## Tool results

- **Escaped:** a tool result has any `<instructions` tag escaped, so it cannot pose as a block (`escape_instructions_tags`).
- **Exempt:** `read-file` and `mcp__mica__read-file`, so an agent can read these files as they are.


## Rollout

- **fx-microloop and fx-microclaude must release first:** an older core ignores `Submit.instructions`, and the agents would get no instructions.
  - **A core says it reads the blocks in its `ready`:** `features: ["instructions"]` (`Ready::claims(FEATURE_INSTRUCTIONS)`, mitp 8.23.0).
  - **The harness folds unless `ready` claims it:** the core's `ready` comes after `configure`, so the first `configure` carries the stable prompt.
  - **A core with no claim** then gets a second `configure` with the whole prompt (`folded`, with a line saying so), and its turns carry no blocks.
  - **Nothing is lost and no start is refused;** the fold is logged as `instructions-folded`.
  - **This covers both cores,** fx-microloop and fx-microclaude.
  - **No `--version` is read:** the claim says what the core does, where a version could only stand in for it.
- **Every agent restarts once;** the prompt cache is cold once.
