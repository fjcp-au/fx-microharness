# Roles

An agent's role adds a second set of instructions to the common ones, and may set its tier and its everyday tools. This page covers how the harness finds and applies a role; the role names and their text are fx-agents-arch's (`docs/designs/2026-12-06-135630-roles-and-clearing-design.md`).


## The idea

- **One open name per agent:** `role` in its `agent.json`; any folder name will do (letters, digits, `-` and `_`, at most 64)
- **Kept in lower case:** `Coding` is kept as `coding`, so a role is one folder on every file system
- **`default` is no role:** it is the word for none, and refused as a name
- **Set at start:** `--role NAME` (maha passes `start-agent`'s `role`); a bad name is a usage error
- **Set later:** the `role` tool or `/role NAME`; `/role default` takes it away; bare, it lists the roles there are
- **An unknown role is refused** (001219): `/role` and the `role` tool refuse a name no level has a folder for, and list the roles there are
  - `other` stays allowed, and `default` takes the role away
  - a role given on the command line (`--role`) only warns, since the human sees it at once


## Where a role lives

- **Folders:** `roles/<role>/` and `roles.local/<role>/` in each level's config folder: `$(user-config)/`, `$(macrospace-config)/` and `$(microspace-config)/`
- **What a folder holds:** `AGENTS.md`, `rules/`, `MEMORY.md`, `skills/` and `config.toml`, as a level does
- **`.local`:** this machine's own, kept out of git, as for the levels


## The prompt

- **`$(role)` in the recipe:** a whole path segment, valued by the agent's role; with no role it has no value, so a line with `undefined=ok` is skipped (mitp's `expand_recipe_path`)
- **`--check` with no role:** every `$(role)` line shares one row, `$(role) lines --- no role (the agent has none)`, instead of an `undefined` row each
- **`--check --role R`** (161731) reports as an agent with role R would load:
  - the role, and the `roles/R/` folders that exist at each level (or that none was found)
  - the prompt's tree with R's `AGENTS.md`, rules, memory and skills, and R's tier and `[tools] always`
  - a clash in R's rules or skills as a fatal finding, as it refuses that agent's start
  - a bad name is a usage error, as at a start; with no `--role` the output is as above
- **The shipped recipe's lines:** after each common block, the same files from each level's role folders, broadest first (`assets/SYSTEM-PROMPT.md`)
- **Clashes:** a role's rule or skill named like a common one, or like its own role's at another level, refuses the start of an agent of that role, and `/role` refuses to take it (`config::clashes`)
  - another role's clash never refuses a start
  - `--check-clashes` reports every role's
- **Memory:** a role's `MEMORY.md` is read, never written by an agent, by design
  - no sandbox rule lets a command write it, and `remember` writes the microspace's
  - it changes by review, as rules do


## The role's config

- **`[inference] tier`:** used when the agent pins none; the agent's own pin wins ([model-tiers.md](model-tiers.md)); the narrowest level's wins; a bare `tier` is left out with a warning
- **`[tools] always`:** these tools load in full, added to the config's own `always` list; every level's lists add up
- **A bad file or key** is left out, with a warning in the log (target `roles`)


## Changing role in a running agent

- **When:** the agent's call waits for its turn's end; a human's `/role` runs at once
- **What happens:** the role is written to `agent.json`, the provider resolves again (the role's tier), and the prompt is built again
- **The Claude core starts again:** it reads its prompt only at start, so the role is in its run key (`cores/link.rs` `run_key`); the next turn starts it with the new prompt
- **The micro core** takes the new prompt in its next `configure`
- **One restart:** a role set at an install's restart needs no second one


## Where it lives

| What                              | Where                                       |
| --------------------------------- | ------------------------------------------- |
| the role and its folders          | `microharness-core/src/roles.rs`            |
| reading the role's config         | `microharness-config/src/config/roles.rs`   |
| `$(role)` in the recipe           | `conversation/rules/recipe.rs` (`Levels`)   |
| the role's tier                   | `conversation/providers.rs` `resolved_from` |
| the tier for an agent not running | `inference/starts_with.rs` `with_role_tier` |
| the role's tools                  | `tools/dispatch.rs` `tools_with_role`       |
| the restart                       | `cores/link.rs` `run_key`                   |
