# One config hierarchy: design draft

**Status:** approved by arch, 2026-11-19 (+11:00), as amended below (the shipped file is `defaults.toml`; no user-level `config.toml` tier for now). Not yet agreed with the user on the rename, which comes before any implementation. Docs only: nothing here is built. Backlog: fx-agents-arch `20261118205113-miha-mito-one-config-hierarchy`, asked for in mail `20261119065122-arch-miha`. It was written against fx-microharness 2.8.0 and mitp 4.7.0, and checked against the code of each program named below, as far as it shows from miha's side.

**Short answer:**
- **Three levels, one set of kinds.** Each level (user, macrospace, microspace) holds config, instructions, rules, skills, the three curated script directories and memory, each with a `.local` twin
- **One `.local` rule.** It is this machine's layer of the same level: read after the shared one, kept out of git; a same-named entry replaces, a single file adds or overrides by its format
- **Rollout.** The installer does the renames; no program migrates at launch (see "Rollout that runs itself", which says why and what the user's "at first launch" becomes)
- **Order of work.** mitp first, then mito and miha, then misk, then macs and maha


## Today, exactly

Levels, broadest first: **user** is `$(user-config)/` (`~/.config/fx-agents/`), **macrospace** is `$(macrospace-config)/` (`.macrospace/`, when the microspace sits in one), **microspace** is `$(microspace-config)/` (`.microspace/`).

**The table, corrected against the code (miha 2.8.0).** The backlog's table is from 2.4.0; the cells in bold differ from it.

| Kind                  | User                                                                                       | Macrospace                                                                             | Microspace                                                                      |
| --------------------- | ------------------------------------------------------------------------------------------ | -------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------- |
| Toolbox and inference | `microspace.toml` (**the shipped defaults**), `microspace.local.toml` (**the user's own**) | none for miha and mito; **`config.toml` + `config.local.toml` for maha and macs only** | `config.toml` + `config.local.toml`                                             |
| Instructions          | `AGENTS.md` + `AGENTS.local.md`                                                            | `AGENTS.md` + `AGENTS.local.md`                                                        | `.microspace/AGENTS.md`, then `$/AGENTS.md`, then `.microspace/AGENTS.local.md` |
| Rules                 | `rules/` + `rules.local/`                                                                  | none                                                                                   | `rules/` + `rules.local/`                                                       |
| Skills                | `skills/` + `skills.local/`                                                                | none                                                                                   | `skills/` + `skills.local/`                                                     |
| Curated scripts       | `safe-scripts/`, `unsafe-scripts/`, `reported-scripts/`, **each with a `.local` twin**     | none                                                                                   | the same three, **each with a `.local` twin**                                   |
| Memory                | none                                                                                       | none                                                                                   | `MEMORY.md` + `MEMORY.local.md`                                                 |
| System prompt         | `SYSTEM-PROMPT.md` (the shipped one) + `SYSTEM-PROMPT.local.md`                            | none                                                                                   | none                                                                            |

**What the backlog's table had wrong:**
- **`microspace.toml` is not the user's file.** It is the shipped defaults (a header and a sha256, installed by `fx-agents-install`, never edited). The user's own file is `microspace.local.toml`. So "user level: config + config.local" is, today, "shipped + user's"
- **A macrospace config exists, for two programs.** `$(user-config)/macrospace.toml` + `macrospace.local.toml`, then `$(macrospace-config)/config.toml` + `config.local.toml`, format `fx-macrospace-config`, tables `[macroharness]` and `[macroscope]`. maha reads it in `macroharness-spaces/src/config.rs`, macs in `MacroSpaceConfig.swift`, and mitp's `config_tiers::macrospace_tier_files` lists the files. Neither miha nor mito reads it
- **Scripts have `.local` twins** since mitp 4.7.0, at the user and microspace levels (miha 2.7.1 warns about a writable script directory)
- **Scripts have a third kind**, `reported-scripts/`, and a fourth source: the shipped scripts compiled into mito's binary

### Per program

**miha** (fx-microharness) is the only program that reads instructions, rules, skills, memory and the system prompt, and it reads every other kind too:

| Kind                  | Files, in the order read                                                                                                                                         | What a `.local` does                                                                                                                                                                                      |
| --------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Toolbox and inference | `microspace.toml`, `microspace.local.toml`, `config.toml`, `config.local.toml` (an anonymous session: the first two only)                                        | a later tier wins: tables merge key by key, scalars take the latest, value lists are replaced whole; `[toolbox] rules` run 4 to 1 and the first match wins; `[toolbox.env]` rows run 1 to 4, with `unset` |
| Instructions          | user `AGENTS.md`, `AGENTS.local.md`; macrospace `AGENTS.md`, `AGENTS.local.md`; microspace `.microspace/AGENTS.md`, `$/AGENTS.md`, `.microspace/AGENTS.local.md` | **adds**: every file found is injected, in that order, the narrower last; one file reached twice (a symlink) is read once                                                                                 |
| Rules                 | per level, user then microspace: `rules/`, then `rules.local/`                                                                                                   | **replaces within its level**: a `.local` rule of the same file name hides the shared one; across levels rules add                                                                                        |
| Skills                | per level, user then microspace: `skills/`, then `skills.local/`                                                                                                 | the same as rules, by skill directory name                                                                                                                                                                |
| Curated scripts       | through mitp: shipped (compiled in), user, microspace; at each level the shared directory and its `.local` twin                                                  | **replaces within its level**; a name found at two levels or in the shipped tier is a collision, an error, not an override                                                                                |
| Memory                | `.microspace/MEMORY.md`, `.microspace/MEMORY.local.md`                                                                                                           | **adds**, after every instruction file; the 200-line note applies to each                                                                                                                                 |
| System prompt         | `SYSTEM-PROMPT.md`, `SYSTEM-PROMPT.local.md` in the user dir                                                                                                     | **adds**, after the shipped text                                                                                                                                                                          |

**mito** (fx-microtoolbox) reads the toolbox chain through mitp's `load_toolbox_chain` (the same four files, the same merge rules), and runs the curated scripts that mitp's `scripts` module finds (the same directories, the same collision rule). It reads no instructions, rules, skills or memory.

**milo and micl** (the two cores) open no config file: miha hands them the system prompt, the tools and the model over the protocol, and a test holds that. They have no place in the hierarchy.

**maha and macs** read the macrospace chain above, and maha reads the toolbox chain through mitp's loader for its viewer. As far as miha's side shows, they read no instructions, rules, skills or memory themselves. What each reads beyond this is theirs to confirm (this draft did not read macs's screens); nothing in miha depends on it.

**The user-level layout on the user's laptop:** `AGENTS.md`, `rules`, `skills` and the three script directories are symlinks into `tools/fx-microskills/`; the `.local` twins, `microspace.toml`, `microspace.local.toml` and `secrets/credentials.toml` are real files beside them. So the user level is partly shipped (through misk) and partly his; the `.local` twins are what lets one directory be both.


## The gaps, with a recommendation for each

### The microspace's two instruction files

Today both `.microspace/AGENTS.md` and `$/AGENTS.md` load. Of the microspaces in the suite, only misk has both; every other has `.microspace/AGENTS.md` alone.

**Recommendation: keep both, and say what each is.**
- **`.microspace/AGENTS.md` is the level's file**, the one every other level has, and the one with a `.local` twin
- **`$/AGENTS.md` is the repo's own file**, which other AI tools read; miha reads it if it is there, between the two, and nothing writes it
- **Why not drop `.microspace/AGENTS.md`:** it is the only one a macrospace can keep out of a product repo's git, and every agent's existing file would have to move
- **Why not drop `$/AGENTS.md`:** other tools read it, and misk, which has both, would lose text
- **What changes:** nothing in the code; the docs name the two roles, and `--init` keeps writing `.microspace/AGENTS.md` only

### Renaming the user level's `microspace.toml`

**Recommendation: yes, with the shipped file taking a new name.** The user level then reads `config.local.toml`, and the shipped defaults become `defaults.toml`, still with its header and sha256, still unedited. **A user-level shared `config.toml` is left out for now** (arch's decision): only the two existing files are renamed.

| Today                                  | After                              | Holds                              |
| -------------------------------------- | ---------------------------------- | ---------------------------------- |
| `$(user-config)/microspace.toml`       | `$(user-config)/defaults.toml`     | the shipped defaults, never edited |
| `$(user-config)/microspace.local.toml` | `$(user-config)/config.local.toml` | this machine's own settings        |

- **The chain keeps its tiers:** defaults, user `config.local.toml`, then the macrospace's, then the microspace's. The merge rules do not change, only the names of the files and the macrospace's place in mitp's list
- **A shared user-level `config.toml` can be added later,** when someone needs one (a user keeping `$(user-config)/` in a dotfiles repo, say). It would sit between `defaults.toml` and `config.local.toml`, in the same list: defaults, user `config.toml`, user `config.local.toml`, macrospace, microspace. Adding it is one entry in mitp's list and nothing to migrate, because an absent file is read as empty
- **Why a new name for the shipped file, not for the user's:** every other level calls its shared file `config.toml`, and the user is the one who edits; a name that says "shipped" says it at a glance (`defaults.toml`), where `microspace.toml` says nothing
- **The format stays** `fx-microspace-config`, `version = 2`: the files' content does not change, only their names. A version bump would make `--check-data` call every file unreadable for no reason
- **The macrospace files `macrospace.toml` and `macrospace.local.toml`** (user level, for maha and macs) stay: they carry other programs' tables, and miha ignores them

### Memory at the user and macrospace levels

**Recommendation: yes for both, in a later step than config.** Each level gets `MEMORY.md` and `MEMORY.local.md`, read after every instruction file, broadest first.

- **What goes where:** a fact goes to the broadest level it is true for. the user's preferences found while working: user. A fact about the suite's repos together: macrospace. This repo's gotchas: microspace (as today). The system prompt's Memory section says so
- **The prune note** (200 lines) applies to each file, so the total is bounded by three files
- **The cost:** every session reads all three, so a careless write at the user level costs every agent context. The prompt's rule against instructions in memory stays
- **A write needs the sandbox's leave:** the rules deny a write under `$(user-config)/` and the macrospace's config directory today (to be confirmed against `microspace.toml`'s rules in the step that builds it); the shipped defaults gain a rule that allows the `MEMORY*.md` files alone
- **`.local` at the user level:** a machine's own facts (this laptop's paths) in `MEMORY.local.md`, as in a microspace

### The macrospace level for config, rules, skills and scripts

**Recommendation: yes, each at `$(macrospace-config)/`, with the same names as the other levels,** and read between the user and the microspace.

| Kind            | New at the macrospace level                                                                                                        | Read by                 |
| --------------- | ---------------------------------------------------------------------------------------------------------------------------------- | ----------------------- |
| Toolbox config  | `microspace.toml` + `microspace.local.toml` (as built; this table first proposed adding `[toolbox]` to the existing `config.toml`) | miha, mito              |
| Rules           | `rules/` + `rules.local/`                                                                                                          | miha                    |
| Skills          | `skills/` + `skills.local/`                                                                                                        | miha                    |
| Curated scripts | `safe-scripts/`, `unsafe-scripts/`, `reported-scripts/`, each with a `.local` twin                                                 | mitp (so miha and mito) |
| Memory          | `MEMORY.md` + `MEMORY.local.md`                                                                                                    | miha                    |

- **Two files, as built** (fx-agents-arch `docs/technical-design.md`, "The levels"; this design first proposed one):
  - the macrospace's microspace config is `$(macrospace-config)/microspace.toml` and `microspace.local.toml`, in the `fx-microspace-config` format
  - they are two more tiers, after the user's two and before the microspace's two
  - the macrospace's `config.toml` and `config.local.toml` stay the macrospace config, for maha and macs
- **The tier slot** was kept open in `config-tiers-design.md` ("adding `.macrospace/config.toml` between tiers 2 and 3 is a list entry")
- **Rules and skills** add across levels as they do today, so this is a new directory per kind and a longer list, not new behaviour
- **Scripts keep their collision rule across levels.** This is the one place the macrospace is not simply "one more level that can override": a script runs on the host with no approval, so a narrower level silently shadowing a vetted broader one is the thing the collision error prevents. A macrospace script with the name of a user script is an error naming both files. The cost is that a name cannot be re-used at a narrower level, which is cheap
- **Anonymous sessions** have no macrospace, as before, and read the user level only
- **Sandbox:** the macrospace's directories are writable by the microspace's session today only if the rules say so; they stay read-only to the agent (the same as `$(user-config)/` is), except `MEMORY*.md` above


## One rule for `.local`

**A `.local` is this machine's layer of the same level: it sits beside its shared counterpart, is kept out of git, and is read just after it.** What "read after" means depends on the shape of the thing, and is the same at every level:

| Shape                             | Examples                                     | A `.local` ...                                                                                 |
| --------------------------------- | -------------------------------------------- | ---------------------------------------------------------------------------------------------- |
| A directory of named entries      | `rules/`, `skills/`, the script directories  | **replaces** the shared entry of the same name; every other name adds                          |
| A single text file read as text   | `AGENTS.md`, `MEMORY.md`, `SYSTEM-PROMPT.md` | **adds**: both are read, the `.local` after                                                    |
| A single file read as a structure | `config.toml`                                | **overrides** by the file's merge rules (tables merge, scalars take the latest, lists replace) |

**Across levels,** broadest first and the narrower later, in every kind: instructions and memory add, so the narrower is read last; rules and skills of different levels add, even under one name; config merges. **The one exception is curated scripts, where one name at two levels is an error,** for the reason above. It is a property of scripts, not of `.local`, and the docs say so where scripts are described.

- **No `.local` at the shipped tier:** the shipped files (`defaults.toml`, `SYSTEM-PROMPT.md`, the scripts compiled into mito) are the installer's and are replaced on a release; the user's changes belong in a `.local` or a shared file of a level
- **Who writes a shared file and who a `.local`:** a person or an agent edits either; the `.local` is the one for what is true of this machine alone
- **Not in the rule:** `secrets/` (API keys) and `claude/` (the Claude core's private directory), which are the machine's by nature and are ignored whole


## Packages: an installed folder a level loads (050101)

- **The key:** `[level] packages = ["PATH", ...]` in each level's config file, read by microprotocol (`config_tiers::level_packages`)
  - the `config.toml` of the user's and macrospace's config folders and of the microspace's, each with its `config.local.toml` winning
  - a path is absolute or starts with `~/`; a relative path is refused, and so is the key in a `microspace.toml`
  - read per level, never merged: a later file replaces the list whole
  - the code is `config/packages.rs`, a thin wrapper over that reader
- **Load order:** a package loads as part of its level, before the level's own files
  - covers `AGENTS.md`, `rules/`, `skills/`, and each role's `AGENTS.md`, `rules/`, `skills/` and `config.toml`
  - a role's `MEMORY.md` stays in the level's own `roles/<role>/`, so it stays writable
- **A missing folder** refuses the start, naming the key and the file; there is no fallback
- **A name in a package and in any level** (or in two packages) refuses the start, as at two levels
- **A package folder** is laid out as a level folder is
- **Not read here:** script tiers (fx-microprotocol), a role check at an agent's start (fx-microagent)
- **No `packages` key is set in fx-agents** until the split's last step


## The ignore list

The `.gitignore` that `--init` writes for a new microspace (`crates/microharness-config/assets/init/microspace/gitignore`) lists every `.local` file and folder (`/config.local.toml`, `/AGENTS.local.md`, `/MEMORY.local.md`, `/SYSTEM-PROMPT.local.md`, `/rules.local/`, `/skills.local/` and the three script tiers' `.local` folders), plus `/secrets/`, `/claude/` and `/agents/`. A session start appends any of these lines an existing `.gitignore` lacks (`gitignore.rs`).

- **Fix in the first step of miha's work:** add the three entries to the template, and the macrospace's `--init` writes the same list for `.macrospace/`
- **For existing microspaces,** the installer cannot know where they are, so miha repairs it at session start: it appends the missing `.local` lines to the microspace's own `.gitignore`, once, and says so. This is a repair of a file the harness wrote, not a format conversion, so it does not breach "Fresh install, not migration"; a `.gitignore` with no lines of the harness's own is left alone, with a warning


## Rollout that runs itself

**The tension.** The backlog says "migrations at first launch". The functional design's "Fresh install, not migration" says the opposite: a release reads only the current format and converts nothing; `fx-agents-install` runs `fx-microharness --check-data`, archives what the new version cannot read to `$(user-state)/archive/<UTC date-time>/`, and installs. That policy exists so no program carries code for formats it no longer writes, and so a downgrade finds what it expects.

**Recommendation: keep the policy, and make the installer the migrator.** the user still does nothing by hand, and no program carries a converter. The installer is the one thing that already runs at every update, before the new version starts.

What the installer (misk's `fx-agents-install.py`) does on the release that introduces the names:

| Step                                                                           | Why                                                                                  |
| ------------------------------------------------------------------------------ | ------------------------------------------------------------------------------------ |
| Rename `microspace.toml` (the one with the shipped header) to `defaults.toml`  | the shipped file is replaced by the new release anyway, so this is just the new name |
| Rename `microspace.local.toml` to `config.local.toml`                          | the user's own file, content unchanged; the old name is not kept                     |
| If both an old and a new name exist, keep the new, archive the old, and say so | never a silent loss                                                                  |
| Run `--check-data` last, and report what it finds                              | the existing finding, now also naming a file in an old place                         |

- **What "first launch" becomes:** the installer's run is the first launch after an update. A program started without the installer (a `cargo install` by hand) finds no `defaults.toml`, falls back to its own embedded copy of the defaults (the behaviour it already has when tier 1 is missing), and names the old file in a one-line warning with the command to run (`fx-agents-install`). It does not move the file
- **The `.gitignore` repair** is the one thing miha does itself at launch, as the paragraph above says
- **Per-microspace changes** (a `.macrospace/config.toml` gaining `[toolbox]`, rules directories appearing) need no migration: a missing file or directory is read as empty, so the new levels switch on when someone creates them
- **A downgrade** after the rename finds no `microspace.toml`. The installer's archive holds the old files, and a downgrade is an install of that version, which restores them. This is the same as every format change before it
- **If arch prefers a migrator in the program** after all, the smallest form is a `--migrate-config` step miha runs once at startup before it reads anything, writing a marker in `$(user-state)/`. It would be the first converter in the suite, and the functional design's policy would need its exception written down; recommended against


## Steps

Each step names what it waits for. Steps with the same dependency can run in parallel. Every program's docs change in its own step.

| #   | Repo       | Waits for | What                                                                                                                                                                                                                                                                                                                                                          |
| --- | ---------- | --------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 1   | mitp       | nothing   | the user-level tier list (`defaults.toml`, `config.local.toml`) and the macrospace tier between user and microspace in `config_tiers`; the script directories at the macrospace level, with the collision rule; readers of the macrospace file ignore tables not theirs; the header helper reads `defaults.toml`; release                                     |
| 2   | mito       | 1         | rebuild on mitp; the toolbox chain and scripts follow; tests for a macrospace script and its collision; release                                                                                                                                                                                                                                               |
| 3   | miha       | 1         | load the new chain; read the macrospace's rules, skills and memory, and the user's memory; the sandbox rule for `MEMORY*.md`; the prompt's Memory section; the `.gitignore` template; `--init` and `--check-data` for the new names; docs: functional and technical design, `config-reference.md`, this document's "Today" turned into the reference; release |
| 4   | misk       | 3         | `fx-agents-install.py` performs the renames; the shipped `defaults.toml` replaces `microspace.toml` in the archive; the setup docs and the `fx-agents-install` skill say `config.local.toml`; the symlinked user dir gains a `MEMORY.md` only when the user writes one; release                                                                                  |
| 5   | maha, macs | 1         | maha rebuilds on mitp and keeps its own `[macroharness]` reader, now beside `[toolbox]` in the same file; macs's `MacroSpaceConfig.swift` ignores the `[toolbox]` table (confirm) and shows the macrospace's rules, skills and scripts if it wants to; each repo's own call                                                                                   |
| 6   | milo, micl | 1         | the mitp bump only; no behaviour change                                                                                                                                                                                                                                                                                                                       |
| 7   | arch       | 3         | the product backlog and the suite docs name the levels and the `.local` rule                                                                                                                                                                                                                                                                                  |
| 8   | the user      | 4         | `install-release`, which runs the renames; nothing by hand                                                                                                                                                                                                                                                                                                    |

**Order, if one release has to carry less:**
- **First:** the `.gitignore` entries (step 3's one line, no dependency), because a `.local` script directory is committable today
- **Second:** the macrospace level for rules, skills and scripts (no rename needed)
- **Third:** the rename of the user's files (steps 1, 3 and 4 together, since the installer and the programs must agree on the names)
- **Last:** memory at the user and macrospace levels

**The tests that prove it:**
- **mitp:** the tier list with and without each file; the merge rules unchanged over the new list; a macrospace script and a user script of one name give a collision naming both; a macrospace file with `[macroharness]`, `[macroscope]` and `[toolbox]` is read by each reader without error
- **miha:** rules and skills from three levels, the `.local` replacement within each level and the add across levels; the instruction and memory order over three levels; `--check-data` on a user directory with the old names
- **misk:** the installer renames, archives on a conflict, and is a no-op on a second run
- **Anonymous:** the user level alone, never a macrospace's or microspace's file, even when present


## Decisions

Arch's, 2026-11-19, on commit `c81d0a6`:
- **The shipped file's name** is `defaults.toml`
- **The user's shared `config.toml`** is left out for now (see "Renaming the user level's `microspace.toml`")
- **Rollout:** "Fresh install, not migration" stays; `fx-agents-install` is the migrator and miha repairs a microspace's `.gitignore` at session start; no migrator inside the program
- **Instruction files, memory, the macrospace level and the one `.local` rule:** as recommended above, memory last
- **Theirs to confirm, in their own step:** maha's and macs's readers (that each ignores the tables that are not its own, and what each shows of the new levels)
- **Before any implementation:** the user agrees the rename
