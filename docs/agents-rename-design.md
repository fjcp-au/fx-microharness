# Agents rename: design

Status: **approved** by the user, 2026-11-19 21:11+11:00 (his answers are recorded under "Decisions on the open questions"); design only, unbuilt. Written 2026-11-19 for arch's review; arch sends the requests to the other repos. This is phase 3 of the agents backlog item (`20261117095248`); the words themselves were settled in phase 1 (arch's `docs/concept.md` glossary).


## What changes, in one paragraph

- What MICA calls a "conversation" (the long-running dialogue, and the session that serves it, active or inactive) is called an **agent** everywhere a person or another program sees the name
- The on-disk store moves from `.microspace/convos/` to `.microspace/agents/`, beside `.microspace/mail/`
- Old names keep working as aliases for a stated period, then are retired
- The data moves once, by a one-off upgrade script that the installer runs; programs carry no migration code
- The wire keeps its names: they are protocol identifiers, and renaming them buys nothing


## the user's calls (2026-11-19)

- `.microspace/convos/` becomes `.microspace/agents/`, with `z_archive/` inside it (it already sits inside `convos/`, so it simply moves with it)
- `/convo` becomes `/agents`, with `/microagents` as an alias; the old command names stay as aliases for a while
- The migration is a one-off upgrade script run when that version is installed, not a first-launch migration that lives on in the programs
- "Agent" is the word for a conversation and its session, active or inactive


## Principles this design follows

- **Fresh install, not migration** (arch `docs/fresh-install-design.md`): a program reads only the current format; one that finds old data refuses to start, says what and where, and moves nothing
- **Readers first**: no program writes the new name until every program that reads the store can read it
- **Aliases are exact-match only**: an old name never joins the prefix matching of the slash-command resolver, so adding names creates no new ambiguity
- **Nothing moves under a live session**: a held `mica.lock` stops the move for that microspace, and the script says so
- **Rename what people and programs type or read; keep identifiers that only decoders see**: wire names, the segment header and the `meta.json` field names stay


## Names: what changes and what doesn't

Verdicts: **renamed** (the old name is gone once aliases retire), **aliased** (new name primary, old name accepted through the alias period), **kept** (no change).

| Name                                                                                                     | New name                             | Verdict                                 | Notes                                                                                                                                                                                                   |
| -------------------------------------------------------------------------------------------------------- | ------------------------------------ | --------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `.microspace/convos/`                                                                                    | `.microspace/agents/`                | renamed, by the upgrade script          | Readers accept both until retirement (step order below); miha writes only the new one                                                                                                                   |
| `anonymous_state_dir(folder)/convos/`                                                                    | `…/agents/`                          | renamed, by the upgrade script          | Same rule as a microspace's store                                                                                                                                                                       |
| `convos/z_archive/`                                                                                      | `agents/z_archive/`                  | moves with its parent                   | Name kept                                                                                                                                                                                               |
| `convos/files.toml` (file-session index)                                                                 | `agents/files.toml`                  | moves with its parent                   | Name kept                                                                                                                                                                                               |
| `<stamp>[-slug]/`, `meta.json`, `mica.lock`, `segments/`                                                 | same                                 | kept                                    | The agent's id is its directory name, unchanged                                                                                                                                                         |
| `/new-convo`                                                                                             | `/new-agent`                         | aliased                                 |                                                                                                                                                                                                         |
| `/switch-convo`                                                                                          | `/switch-agent`                      | aliased                                 |                                                                                                                                                                                                         |
| `/rename-convo`                                                                                          | `/rename-agent`                      | aliased                                 |                                                                                                                                                                                                         |
| `/delete-convo`                                                                                          | `/delete-agent`                      | aliased                                 |                                                                                                                                                                                                         |
| `/compact-convo`                                                                                         | `/compact-agent`                     | aliased                                 |                                                                                                                                                                                                         |
| `/convo` (and its verbs `new`, `switch`, `rename`, `delete`)                                             | `/agents` (same verbs)               | aliased; `/microagents` is an alias too | `/convo` stays an alias through the same period                                                                                                                                                         |
| `--list-convos [--json]`                                                                                 | `--list-agents [--json]`             | aliased                                 | The JSON shape is unchanged, so a caller only swaps the flag                                                                                                                                            |
| `--delete-convo TARGET [--json]`                                                                         | `--delete-agent TARGET [--json]`     | aliased                                 |                                                                                                                                                                                                         |
| `--conversation`                                                                                         | `--agent`                            | aliased                                 |                                                                                                                                                                                                         |
| `MICA_CONVERSATION`                                                                                      | `MICA_AGENT`                         | aliased                                 | miha exports both to tools and scripts; readers read the new one, else the old                                                                                                                          |
| `MICA_CONVERSATION_TMP`                                                                                  | `MICA_AGENT_TMP`                     | aliased                                 | As above                                                                                                                                                                                                |
| `MICA_RESTART_CONVERSATION`                                                                              | `MICA_RESTART_AGENT`                 | removed                                 | miha only; both are gone: a restart passes `--restart-from` (105914)                                                                                                                                    |
| `[conversation]` config table (`prompt_template`, `tab_title_template`, `alert_sound`, `replay-entries`) | `[agent]`                            | aliased                                 | The keys inside keep their names; the old table is read, with a one-line warning naming the file; files are never rewritten for the user                                                                |
| System prompt Terminology                                                                                | "agent" replaces "conversation"      | renamed                                 | Directory, env vars and commands as above; "conversation" survives only as the word for an agent's history                                                                                              |
| `/provider` and other help and status text                                                               | "agent"                              | renamed                                 | Goldens regenerate                                                                                                                                                                                      |
| Wire line types `conversation-changed`, `conversation-deleted`, `conversation-divider`                   | same                                 | kept                                    | Protocol identifiers; a rename breaks decoders and recorded fixtures for no benefit (`conversation-divider` is no longer sent: a switch hands the agent to a new MICA)                                  |
| Wire `conversation` fields (`history-begin`, `prompt`, `replay-more`, `conversation-deleted`)            | same                                 | kept                                    | As above                                                                                                                                                                                                |
| `harness` feature name `conversation-deleted`                                                            | same                                 | kept                                    |                                                                                                                                                                                                         |
| Segment header `mica-conversation-segment`                                                               | same                                 | kept                                    | It is in every segment file already written                                                                                                                                                             |
| Path strings that name the store in browse and file-session text                                         | follow the directory                 | renamed                                 | Only strings that are a path; an identifier stays (mitp confirms the exact list in its step)                                                                                                            |
| `microharness-convos` crate, `CONVOS_DIR`, `convo_*` functions                                           | `AGENTS_DIR` at once; the rest later | renamed later, at low priority          | The constant's value changes in step 3; crate and function renames are internal and can follow as a behaviour-free refactor                                                                             |
| Docs and comments that mention `convos/` or "conversation"                                               | "agent", `agents/`                   | renamed                                 | What agents read every session (the shipped `SYSTEM-PROMPT.md`, misk's skills and rules, the user and macrospace `AGENTS.md`) changes in steps 3 and 4; every other repo's docs in step 6 at the latest |

Consequences for the slash commands:

- The resolver maps an alias to its canonical name before anything else looks at it, so the `REPOINTING` list, the `SAFE` list, the approval prompt and the logs only ever see the canonical name
- A slash tool goes by its canonical name only; the old names are for typing, though a call of a human-only command's old name is refused as that command
- `/a` is unique today (`attachments`); once `/agents` exists it is ambiguous, and `/at` and `/ag` become the short forms
- `/m` stays `model`, because `/microagents` is an exact-match alias and takes no part in prefix matching
- `/n`, `/s`, `/r`, `/d` and `/c…` keep their initials, since only the suffix changes


## Who reads or writes the store today

Each repo's classification is from reading it; the owner confirms by grepping its own tree before its step and says so in its reply. The size column is only a rough guide, from arch's inventory of files mentioning `convos`.

| Repo | Files mentioning `convos` | What it does with the name                                                                                                                                                                                                                                                            | Kind of change                                                                     |
| ---- | ------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------- |
| miha | many                      | Defines `CONVOS_DIR`; writes the store; slash commands, CLI flags, `--check-data`, `.gitignore`, config table, system prompt, goldens                                                                                                                                                 | code, config, docs, goldens                                                        |
| mitp | few                       | `locations.rs`/`roots.rs` read `MICA_CONVERSATION_TMP`; `segment.rs`, `browse.rs`, `file_session.rs` and their docs name `convos/`                                                                                                                                                    | code, docs                                                                         |
| mito | few                       | `report.rs` reads `MICA_CONVERSATION`; `shell.rs` the `_TMP` one                                                                                                                                                                                                                      | code                                                                               |
| mama | many                      | `__main__.py` reads `MICA_CONVERSATION`; `routing.py` runs `--list-convos`; the shipped `mail.local.toml` and the tests name `convos/`                                                                                                                                                | code, tests, shipped config                                                        |
| maha | many                      | Reads miha's store directly: `conversations.rs`, `convo_delete.rs`, `sweep.rs`, `scratch.rs`, `files.rs`, `check_data.rs`                                                                                                                                                             | code, tests                                                                        |
| macs | many                      | `Conversations.swift` reads the store and `MICA_CONVERSATION`; tests                                                                                                                                                                                                                  | code, tests                                                                        |
| scki | few                       | `Conversations.swift`; replay fixtures                                                                                                                                                                                                                                                | code, fixtures (wire kept)                                                         |
| micl | few                       | Keeps a `claude-session` file inside each agent's directory (it moves with the directory); its code and docs name `convos/`                                                                                                                                                           | code, docs                                                                         |
| isos | few                       | To confirm: expected fixtures and docs only                                                                                                                                                                                                                                           | docs, fixtures                                                                     |
| mics | few                       | To confirm: expected docs, possibly its store lookup                                                                                                                                                                                                                                  | docs, maybe code                                                                   |
| milo | few                       | To confirm: expected docs only                                                                                                                                                                                                                                                        | docs                                                                               |
| misk | few                       | Its skills and rules (every one that names `MICA_CONVERSATION`, "conversation" or `convos/`) and `SKILL.md` text; and it gains the upgrade script and the installer's pending-upgrade step (step 4)                                                                                   | docs, plus the new script                                                          |
| arch | —                         | Glossary, design docs, backlog                                                                                                                                                                                                                                                        | docs                                                                               |
| all  | —                         | Stored paths containing `convos/`, held outside the name constants: `files.toml`, `meta.json`, segments and user state (miha); maha state under `$(user-state)/`; macs far-restore state (1.151.0) and window restoration; mama recipient keys; micl anything beside `claude-session` | each owner greps in step 2; a reader resolves a found path through the lookup rule |

Also in play, outside the repos' sources:

- **Per-microspace `.microspace/.gitignore`**: it ignores `convos/` today; `agents/` must be ignored too or every conversation becomes committable. miha's step 3 adds the line at startup (as `gitignore.rs` does for the old one); the upgrade script adds it as well
- **Config comments and the mail recipient key** in many repos' `config.local.toml` and `mail.local.toml` mention `.microspace/convos/`; mama reads both in step 2 and updates its shipped file in step 6
- **Stored paths**: a directory rename moves the contents but not references held elsewhere; the step-2 owners grep for a stored path containing `convos/` (see the table row), and a reader that finds one resolves it through the lookup rule; the upgrade script rewrites nothing
- **Live viewers** (macs, macromail) never flock; they treat a non-empty `mica.lock` payload as "in use". After the move they must rescan, which the step-2 readers do when the directory they watch disappears


## Step order

The order exists so nothing breaks in between: every reader can read `agents/` before anything writes it, the data moves only after the program that wants it is installed, and the old names are removed last.

| Step | Who                                                                             | What                                                                                                                                                                                                                                    | Released as (semver per program)               |
| ---- | ------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------- |
| 0    | arch, the user                                                                     | Glossary settled (phase 1); this design reviewed; arch sends the requests below from it                                                                                                                                                 | no release                                     |
| 1    | mitp                                                                            | One lookup rule for the store: `agents/` if it exists, else `convos/`; env helpers read `MICA_AGENT` then `MICA_CONVERSATION` (and the `_TMP` pair); writers of the environment set both; docs say "agent"                              | minor (additive)                               |
| 2    | maha, macs, scki, mama, mito, micl, and isos, mics, milo if they read the store | Each moves to mitp's step-1 release (or, in Swift and Python, applies the same lookup rule) and accepts both names; the docs-only repos update their docs; no one writes `agents/` yet                                                  | minor each (additive)                          |
| 3    | miha                                                                            | Writes `agents/` only and reads only `agents/`; refuses to start on `convos/` without `agents/`; new commands, flags, env names and config table with the old ones aliased; `.gitignore`; the shipped `SYSTEM-PROMPT.md`; docs; goldens | **major**                                      |
| 4    | misk                                                                            | The upgrade script (`--all-quiet`) and the installer's pending-upgrade step (below); the skills and rules that name `MICA_CONVERSATION`, "conversation" or `convos/`; released before step 3's miha is installed                        | minor                                          |
| 5    | mama, others that call by old name                                              | Callers switch to the new names (`--list-agents`, `MICA_AGENT`) once the installed miha has them; mama's shipped config and tests updated                                                                                               | minor each                                     |
| 6    | miha, mitp, every reader                                                        | Aliases retire after the alias period: miha drops the old flags, env names, slash commands and config table; mitp drops the `convos/` fallback and old env reads; the other readers drop their fallbacks; remaining repo docs finished  | miha **major**, mitp **major**, the rest minor |

Notes on the order:

- Steps 2 and 4 can run in parallel with each other and in any order among themselves; step 3 may be built any time after step 1, but it is installed only after steps 2 and 4 are installed
- Between steps 2 and 3 nothing changes for a person: the readers accept a name nobody writes yet
- Between installing miha (step 3) and the upgrade script running, a microspace that still has `convos/` is refused by miha at startup, with the exact command to run; that is the intended safety, not a fault
- The step-3 install is not an ordinary install: see the rollout moment below
- `fx-agents-install` runs the new miha's `--check-data` before installing it; step 3 therefore includes a rule that `--check-data` lists nothing for an un-upgraded `convos/` (the startup refusal is the guard, with its message), or the installer would archive every conversation as unreadable
- No wire break: mitp's protocol version does not move, so the apps' protocol pins do not move; where an app pins a program whose major moves (miha), the pin moves with it, and macs confirms which pins exist


## The rollout moment

In this macrospace nearly every microspace has a live session, under FXMacroscope or maha, most of the time, and those sessions do not quit by themselves. Once the step-3 miha is installed, a `/restart` or a maha relaunch of a still-running agent hits the startup refusal. So the step-3 install is done with everything quit, in this order:

1. The releases of steps 1, 2 and 4 are installed first, as ordinary installs (nothing yet writes `agents/`, so sessions are unaffected)
2. the user quits FXMacroscope, FXNanovisor, maha and every session
3. The step-3 miha is installed (the installer reports the pending upgrade and the command, and, because nothing is held, may run it itself)
4. One command moves everything: `agents-dir.py --root ~/Development/fx-agents --all-quiet` (the installer prints the exact command)
5. Everything is relaunched

What this settles:

- **The self-hosting edge disappears**: no live session holds its own lock, so this microspace's store moves like any other
- **No `--wait`**: sessions do not quit by themselves, so waiting buys nothing; the script refuses at once and lists what is held
- **All or nothing for the run**: with `--all-quiet` a single held lock anywhere stops the whole run before anything moves, so the macrospace is never left half on one name
- **the user runs it as one command**; the doc does not ask him for steps


## Majors

- **miha**: the major moves at step 3, because the layout it reads and writes changes and it refuses the old one, and again at step 6, when the old flags, env names and commands stop working (programs and scripts rely on those)
- **mitp**: minor at step 1 (it only adds a fallback); major at step 6, when the old constants and env reads leave a library API others depend on
- **maha, macs, scki, mama, mito, micl, isos, mics, milo**: minor throughout; at step 6 no program of the suite still writes the old name, so dropping the fallback is not a break between programs
- **misk** (the installer and its scripts): minor at step 4
- **Wire**: no change, so no wire version moves


## Alias period and retirement

- **Length**: 30 days from the release of step 3, and not before every step-5 release is out; arch decides the date and sends the request for step 6
- **Slash-command aliases** are for people only; they retire with the rest in step 6, with the miha major
- **CLI flag and env aliases** are relied on by programs; the step-5 releases move every known caller first, and step 6 is a major so any caller the inventory missed fails loudly rather than silently
- **While aliases exist**: the old name works exactly as before; the help text and docs show only the new name; a use of the old name in a startup argument or config file draws a one-line note naming it and the new one (not an error)
- **Retiring**: step 6 deletes the alias table in one place (`slash_commands.rs`, `entry.rs`, the config reader, the env helpers in mitp); a test asserts the old names now fail with the usual unknown-name message


## The upgrade script

A stdlib-only script (curated tooling runs under `python3 -I`), living in misk beside the installer, e.g. `skills/fx-agents-install/upgrades/agents-dir.py`, with its tests under pytest like the rest. It moves data; no program carries the logic.


### What it walks

Everything the installer knows of; the suite keeps no list of microspaces (arch's "no list kept" change of plan):

- The microspaces named with `--microspace PATH` (repeatable)
- The macrospaces named with `--root DIR` (repeatable): every directory with a `.microspace/` beneath it, to a bounded depth, skipping `.git`, `target`, `node_modules`, `.build` and `tmp`
- When run by the installer: the macrospace above the installer's working directory, and the one above any source checkout that `~/.config/fx-agents/` links into
- The scratch microspaces under `$(user-state)/scratch/`
- `--all-quiet`: the whole of the above in one pass, all or nothing (see below)
- The anonymous stores under `$(user-state)/anonymous/` (each has `convos/` directly)

The gap: a microspace outside all of those is not found. That is acceptable because miha refuses at startup, names the script and gives the command (`… --microspace <path>`) for exactly that path.


### What it does with one microspace

- **Only `convos/`**: take a non-blocking exclusive flock on every `<id>/mica.lock` (the same flock miha's `probe` takes); if all are free, rename `convos/` to `agents/` as one directory rename (atomic on one filesystem; a failure leaves the original in place), then release the locks; add `agents/` to `.microspace/.gitignore` when it lists `convos/` (the old line stays, harmless)
- **Only `agents/`**: already current; nothing to do
- **Neither**: nothing to do
- **Both**:
  - `agents/` empty (no entries): remove it and proceed as for "only `convos/`"
  - `agents/` has entries: skip, report both, move nothing, count it as a failure (two stores may share ids, so a merge could overwrite an agent; the user or the owner resolves it by hand)
- **A held lock** on any agent in the store: skip the whole microspace, say which agent and which pid or program holds it (the lock's payload names it), move nothing, count it as skipped; one directory rename means a store is never half-moved
- **`--all-quiet`** (the rollout mode): first find every store in everything discovered and list every held `mica.lock` (agent id and holder, from the lock's payload); if any is held, print the list, move nothing anywhere and exit 1; if none is, upgrade every microspace as above
- Without `--all-quiet` (a straggler named by miha's startup refusal, or a one-off `--microspace PATH`), a held lock skips just that microspace and the others proceed


### How it reports

- One line per microspace: `upgraded`, `already current`, `skipped: live session (<agent id>, <holder>)`, `skipped: both present`, or `failed: <error>`
- A last line with the totals, and for each skip the one command that finishes it
- Exit code 0 only when nothing was skipped or failed; 1 otherwise
- `--dry-run` prints what it would do and touches nothing
- A record under `$(user-state)/upgrades/agents-dir.json` lists the microspaces upgraded and when; it is the record, not the gate for correctness
- **misk owns the `upgrades/` record schema** (a name, a state of complete or incomplete, a stamp with its offset, and the per-microspace results), so a later upgrade script reuses it rather than inventing its own


### Safe to rerun

- Each microspace's state decides what is done, so a rerun after a partial run finishes only what is left, and a rerun after a full run changes nothing
- The record is written as complete only on a run that skipped and failed nothing; that is what stops the installer running the script again


### How the installer runs it once

- `fx-agents-install` (and so `install-release`, which runs it) ends each invocation with a pending-upgrades step: for each script in `upgrades/` whose record is not complete and whose `requires` (here: installed `fx-microharness` at the step-3 major or later) is met, it runs the script with `--all-quiet` and the discovery above
- It runs after the programs are installed, so the new miha is in place; it runs even when the installer reports every program up to date, because an earlier run may have been refused
- Run from inside a session (the usual case) the script finds that session's own lock held and refuses, moving nothing; the installer then prints what is held and the exact command to run once everything is quit. Run from a plain terminal with everything quit, it simply does the move
- A refusal leaves the record incomplete, so the next installer run tries again; a person can also run the script by hand for any path
- It never runs the script against a macrospace the user did not point it at or that it did not find above


## Tests

Targeted tests only, per step; no full suite (arch schedules that).

- **Step 1, mitp**:
  - The lookup rule over a temporary tree with `agents/` only, `convos/` only, both (new wins) and neither
  - The env helpers with the new name, the old name, both set and neither
  - The environment mitp hands to children contains both names
- **Step 2, each reader**:
  - A fixture microspace in each layout, and one with both; the reader lists the same agents from either
  - Maha: `conversations`, `convo_delete`, `sweep`, `scratch` and `files` against the two layouts; deleting an agent in an `agents/` store works
  - Macs and scki: `Conversations.swift` tests against both directories, and the rescan when the watched directory is renamed away
  - Mama: `routing` and the env-var read with the new and the old name, with a stub that answers `--list-convos`
- **Step 3, miha** (targeted):
  - The slash resolver: every new name resolves; every old name resolves to the same canonical name; an alias does not take part in prefix matching (`/m`, `/n`, `/c`); `/a` reports the ambiguity naming `attachments` and `agents`; `REPOINTING` and `SAFE` act on the aliased forms
  - The store: a new agent is created under `agents/`; `convos/` is never created; both `--list-agents` and `--list-convos` print the same JSON shape; both delete flags work
  - Startup on `convos/` without `agents/` refuses, names the script and the path, and moves nothing (the tree is byte-identical afterwards); with `agents/` present it starts
  - `--check-data` lists nothing for an un-upgraded `convos/`
  - Env: tools see both `MICA_AGENT` and `MICA_CONVERSATION` (and the `_TMP` pair)
  - Both `--agent` and `--conversation` given: an error naming both, whether or not the values agree (one flag, two spellings; giving both is a mistake worth surfacing)
  - The shipped `SYSTEM-PROMPT.md` names no `MICA_CONVERSATION`, `convos/` or `/…-convo` command
  - Config: `[agent]` is read; `[conversation]` is read with the one-line note; both present, `[agent]` wins
  - `.gitignore` gains `agents/`
  - The system prompt renders with the new Terminology; the goldens regenerated (arch schedules `regen-goldens`)
- **Step 4, misk**:
  - Only `convos/`: becomes `agents/`, ids and contents byte-identical, `.gitignore` gains the line
  - Both with `agents/` empty: proceeds; both with entries: skipped, nothing moved, exit 1
  - A held lock (a test process holds the flock): that microspace is skipped, others proceed, exit 1, and nothing in the skipped one has moved
  - Rerun after success: no change, exit 0; rerun after a skip, once the lock is released: finishes
  - `--dry-run` changes nothing; the anonymous and scratch stores are found; a nested macrospace layout is walked and the skipped directories are not
  - `--all-quiet`: with one lock held anywhere, nothing in any microspace moves, the held locks are listed with agent and holder, and exit is 1; with none held, every microspace is upgraded
  - The installer's pending-upgrade step: runs `--all-quiet` when the record is incomplete and `requires` is met; does not run when complete; runs even when every program is up to date; run under a held lock it prints the held list and the exact command
  - The record: written complete only on a clean run; a later script reuses its schema (a test loads a second dummy upgrade's record)
- **Step 5**: each caller's existing tests with the new names; mama's `routing` against a stub that answers `--list-agents` only
- **Step 6**: each program's tests assert the old names are gone (miha: unknown flag and command, config table ignored with the note removed; mitp and readers: `convos/` no longer found)


## Risks

- **A microspace the script never finds** stays on `convos/`, and miha refuses it with the exact command; the cost is one refusal, never data loss
- **A session still running at the step-3 install** is refused at its next `/restart` or relaunch; hence the rollout moment, with everything quit first
- **Archiving by mistake**: the one real danger is the installer's archive step treating `convos/` as unreadable; the step-3 `--check-data` rule and its test exist for this
- **A caller the inventory missed** that reads the old env var or flag keeps working through the alias period and fails at step 6 (a major); the inventory is a grep per repo, so owners confirm it in step 2
- **`.gitignore` not updated** would expose agent histories to a commit; both miha and the script add the line, and both are tested


## Decisions on the open questions

the user, 2026-11-19 21:11+11:00, agreeing to arch's recommendations:

- **Alias period**: 30 days from the step-3 release, and not before every step-5 release is out; then everything retires in step 6
- **`/a`**: the ambiguity is accepted; `/at` and `/ag` are the short forms
- **Config table**: `[conversation]` is renamed to `[agent]`, with the old table accepted and noted
- **Crate and function names** (`microharness-convos`, `convo_*`, and the like): renamed in a behaviour-free refactor after step 3, at low priority; it is a separate backlog item (step 7 below)
- **Both stores present with entries**: reported and left for a person; there is no `--merge`


## Step 7: internal names

After step 3 ships, and at low priority:

- Rename the `microharness-convos` crate, the `convo_*` functions and modules, `list_convos.rs` and `delete_convo.rs`, and similar internal names to the agent words
- Behaviour-free: no change to any flag, command, file or wire name; the tests pass unchanged apart from the names they import
- Own commit, separate from any behaviour change, so the diff is a pure rename
- No version impact on its own (a patch or no release; arch decides)


## Requests arch would send from this

- **mitp**: step 1 (lookup rule, env helpers, docs); step 6 later
- **maha, macs, scki, mama, mito, micl**: step 2 (accept both); step 5 for the callers (mama's `--list-agents`); step 6 later
- **isos, mics, milo**: confirm by grep what they hold; docs, or code if they read the store, in step 2
- **misk**: step 4 (the script with `--all-quiet`, the installer's pending-upgrade step, the upgrades record schema, and the skills and rules that name the old words)
- **arch**: docs of the glossary and design docs; the backlog items for each step
- **miha**: step 3 (including the shipped `SYSTEM-PROMPT.md`), built after step 1's mitp release is out, and installed last, at the rollout moment with everything quit
