# Config in four tiers: design

**Status:** revised to the user's decisions of 2026-11-12 (07:10+11:00); built in fx-microharness 1.79.0 (on fx-microprotocol 1.82.0's `config_tiers`), choice A below taken; tier 1 took the user's general settings in 1.81.0. What it does now: the functional design's "Config in four tiers", and every key in the config reference (microskills' `config-reference.md`, made by `fx-microharness --reference --defaults microspace.toml`). The first proposal (2026-11-11) is in git history. Backlog: fx-agents-arch `20261111050732-miha-config-four-tiers`, with `20261102232553-ship-defaults-as-config` and `20261111051145-macs-config-tiers-and-names`.

**Renamed by config version 2** (fx-microharness 1.91.0; fx-agents-arch `docs/config-v2-design.md`): this design is kept as written, in version 1's names. Read them as:

| Version 1 (below)             | Version 2                                  |
| ----------------------------- | ------------------------------------------ |
| `~$$/`                        | `$(user-config)/` (`~/.config/fx-agents/`) |
| `~$$/config.toml`             | `$(user-config)/microspace.toml`           |
| `~$$/config.local.toml`       | `$(user-config)/microspace.local.toml`     |
| `$$/`                         | `$(microspace-config)/`                    |
| `assets/defaults/config.toml` | `assets/defaults/microspace.toml`          |

Every file now starts with `format = "fx-microspace-config"` and `version = 2`. A program reads only the current format: a file in another version is a finding of `fx-microharness --check-data`, and a session refuses to start on it (the functional design's "Fresh install, not migration").

**the user's decisions:**
- **Tier 1 ships with the release:** a defaults file installed as `~$$/config.toml`, not defaults built into the binary. MICA checks it against the copy that shipped, and warns if they differ, saying to move the change into `config.local.toml`
- **Last known good reads its own tier 1:** a harness run from `~/.local/share/fx-agents/last-known-good/bin/` takes tier 1 from that install's `defaults/microspace.toml` (`config::global_config_file`), so production's newer file can't stop it ([install.rs](../crates/microharness-config/src/install.rs))
- **Any other executable behaves as production does:** the install is found from the executable's real path, never from an environment variable
- **The microspace tiers may change any setting, for now:** no guarded keys, no trust boundary
- **Sandbox rules run top to bottom, from the most specific file to the least:** `$$/config.local.toml`, `$$/config.toml`, `~$$/config.local.toml`, `~$$/config.toml`; no `protected` rules
- **Otherwise as proposed:** the merge rule, secrets unchanged. (The migration this once planned is gone: a file in the old format is archived by the installer, see "Fresh install, not migration" in the functional design)

**Settled since:** "Where the shipped copy lives" is A, the binary's copy as the reference.


## Today

**The files MICA reads:**

| File                                     | Holds                                                                                                          | Read by                                                                                |
| ---------------------------------------- | -------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------- |
| `~$$/config.toml`                        | `[inference]` (provider choice and every provider table), `[agent]`, `[toolbox]`, `[mcp]`; nothing else | the harness; fx-microprotocol's `toolbox_config` loader (the toolbox's viewer, maha's) |
| `~$$/secrets/credentials.toml`           | API keys only                                                                                                  | the harness (the seatbelt denies the tools)                                            |
| `$$/config.toml`                         | `[toolbox] rules` and `env`; `[inference] provider` (a name only) and `allowed-providers`                      | the same                                                                               |
| `$$/config.local.toml`                   | the same tables as `$$/config.toml`; gitignored                                                                | the same                                                                               |
| the binary's `assets/init/*/config.toml` | the `--init` templates; also safe mode's stand-ins                                                             | the harness                                                                            |

**The merge rules as they stand:**

- **`[inference]`:** the provider tables come from the global file alone. The provider pick is local, then microspace, then global. `allowed-providers` is optional in any tier (see below), and the latest tier's replaces the earlier ones
- **`[agent]`:** global only
- **`[toolbox] rules`:** concatenated local, then microspace, then global; first match wins, so a microspace rule shadows a global one, in either direction
- **`[toolbox.env]`:** rows run global, then microspace, then local; a later row with the same name replaces the value in place. A global rule's path expands against the global rows only
- **`shell-path` and `python-path`:** global only (`python-path` must also lie outside the microspace)
- **Anonymous sessions:** the global file alone
- **Safe mode:** a broken part is recorded and replaced by the shipped template's, so the rules are never looser than a fresh `--init`

**The cores read no config files.** The harness sends them everything in `CoreConfig` (provider, `compact_at`, system prompt, and so on). fx-microloop and fx-microclaude open neither config file.


## The tiers

| Tier | File                    | Written by                             | In git     |
| ---- | ----------------------- | -------------------------------------- | ---------- |
| 1    | `~$$/config.toml`       | the release's installer; never by hand | no         |
| 2    | `~$$/config.local.toml` | the user, per laptop                      | no         |
| 3    | `$$/config.toml`        | the repo's committers                  | yes        |
| 4    | `$$/config.local.toml`  | the user, per laptop per repo             | gitignored |

- **Every tier may set every key** (for now). The microspace tiers lose today's restrictions: a provider table, `python-path`, `shell-path` and `[agent]` may all come from a repo
- **What that gives up, knowingly:** a repo's `$$/config.toml` can now send a provider's key to an endpoint it names, or run its own Python through every safe script. Today's guards existed for exactly that. the user accepts it for now; the tier list keeps a trust boundary a later change (a class per tier) rather than a redesign
- **Still refused in every tier:** `api-key` (secrets live in the credentials file, below), and the reserved `[toolbox.env]` names (`MICA_MICROSPACE_ROOT`, `MICA_MICROSPACE_DOTDIR`, the proxy variables): these are harness-frozen facts, not settings
- **`python-path` keeps its one check** (it must lie outside the microspace), since a path inside it is writable by the tools whichever tier names it


## The merge rule, for every key at every tier

**Precedence:** tier 4 over 3 over 2 over 1. "Later" below means higher.

| Kind                             | Rule                                                                                                                                            |
| -------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------- |
| table                            | merged key by key, recursively (provider tables and `headers` included)                                                                         |
| scalar (string, number, boolean) | the latest tier that sets it wins                                                                                                               |
| value list (`allowed-providers`) | replaced whole by the latest tier that sets it                                                                                                  |
| `[toolbox] rules`                | concatenated top to bottom: tier 4's, then 3's, 2's, 1's. First match wins, so each file shadows the ones after it                              |
| `[toolbox.env]` rows             | run in tier order 1, 2, 3, 4, each row seeing the rows before it; a later row with the same name replaces the value in place                    |
| rule path expansion              | a tier's rules expand against the env rows of its own tier and the tiers below it: tier 1's rules see tier 1's rows only, tier 4's see them all |

- **`allowed-providers`:** no longer required in a microspace file. Unset in every tier means all providers; tier 1 ships it unset
- **The rule-path expansion keeps today's property without a boundary:** a microspace file that redefines `HOME` doesn't move tier 1's `~/` denies, because tier 1's rules never see tier 3's rows. It falls out of the order, not a guard

**Removing an inherited value:**
- **Rules:** shadow, never delete. A higher tier puts a rule ahead of the inherited one, e.g. a `deny network api.exa.ai` in tier 2 cancels tier 1's allow. First match wins already, so the loader needs no "remove"
- **Env rows:** a new form, `NAME = { unset = true }`, drops the row inherited so far
- **Scalars:** no unset. Every optional key that can be turned off gets an explicit off value instead (`idle-compact = false`, `alert-sound-path = ""`). `python-path` has no off value: it must name an explicit Python executable, and an empty or unset one (no tier sets it: tier 1 missing, say) is refused at startup like one that doesn't exist, with the same ways out. There is no "first python3 on PATH" fallback; a higher tier overrides it with another path. Only `--safe-mode` starts without one
- **Provider tables:** not removable; `allowed-providers` hides them
- No general `unset`: TOML has no null, and a sentinel string would leak into every value type


## Tier 1: shipped, installed, checked

**The file:**
- The source is `crates/microharness-config/assets/defaults/config.toml` in fx-microharness: today's user `--init` template, grown into the full defaults
- Its first line is a header the release writes: `# fx-microharness 1.NN.0 shipped defaults, sha256 <hash of the rest of the file> --- do not edit: put changes in config.local.toml`
- The hash makes the file self-checking: the body matching its own header's hash means unedited, by any reader, with no other copy to hand

**Where the shipped copy lives, so MICA can compare:**
- **A (recommend). In the binary too, as the reference:** the same file, `include_str`'d at build
  - MICA compares the disk file's body with the copy its own release shipped, so the check can't skew across versions
  - a source build (`install-binaries`) behaves the same
  - `--init user` and safe mode use it too, as they use the templates today (safe mode exists for when the disk files are broken)
  - the copy MICA *loads* is still only ever the disk file, so tier 1 is the file the user sees, as decided
- **B. A reference file beside the config,** e.g. `~$$/shipped/config.toml`, placed by the installer: visible, but it can come from a different release than the binary running, a source build has to place it too, and `--init user` and safe mode would depend on a file that may be the broken one
- **C. Beside the binary in `~/.cargo/bin/`:** a config file in a bin directory, which `cargo install` can't place. Ruled out

**How it gets installed:**
- **The release archive carries it:** the ship step adds `config.toml` (header included) to `fx-microharness-<version>-aarch64-apple-darwin.tar.gz`, beside the binaries; `SHA256SUMS` covers the archive as today
- **fx-agents-install places it** at `~/.config/fx-microagent/config.toml` (and `install-release`, which runs fx-agents-install, with it):
  - missing: written
  - present and unedited (its body matches its header's hash): replaced, whatever release it came from
  - present and edited, or with no header: left alone, and the installer says so: `~/.config/fx-microagent/config.toml has local changes: kept; move them into config.local.toml`
- **`--init user`** writes tier 1 from the binary's copy, plus a commented `config.local.toml` stub. `--init user --force` refreshes tier 1 like the other template files

**The check at startup:**
- **Edited, or no header:** a warning, once per session, naming the file: `~$$/config.toml differs from the shipped defaults: move your changes into ~$$/config.local.toml, then reinstall (or run fx-microharness --init user --force) to restore it`. The edited file is still loaded, so nothing breaks
- **Unedited, from any release:** no warning (041502): microskills ships tier 1, so the binary's copy is not the reference
- **The warnings** for a missing or edited file say to run a microskills install; microskills' `config-reference.md` is the config reference (made by `fx-microharness --reference --defaults microspace.toml`)
- **Missing:** a warning; the session loads tiers 2 to 4 over the binary's copy, as if it were on disk
- **From last known good** (191703): the advice for a missing or edited file says to print last known good's own copy (`<root>/bin/fx-microharness --print-defaults > FILE`, or `--print-system-prompt`), never `--init user`, which writes production's config (`install::reinstall_advice`; the same for the system prompt's file)
- A warning, never a refusal: a stale or edited tier 1 is still a readable file


## Secrets

- No change. Keys stay in `~$$/secrets/credentials.toml`, never in a tier
- A key named `api-key` in any tier is a startup error pointing at the credentials file, so a key can't be pasted into a committed `$$/config.toml`


## Safe mode and anonymous sessions

- **Anonymous:** tiers 1 and 2 only; there are no microspace tiers (as today's "the global file alone")
- **Safe mode, in tier terms:**
  - A broken tier 2, 3 or 4 file (unparsable, or a refused key) is left out whole, and recorded
  - A broken disk tier 1 falls back to the binary's copy
  - Every part that still fails falls back to tier 1 alone, as today. Rules never loosen: the fallback is tier 1's rules and the shipped microspace template's
- The file is the unit, not the table: partial merges are hard to reason about, and safe mode exists to start the session that fixes the file


## The cores, fx-microskills, and a macrospace tier

- **The cores:** kept out of the chain. They read nothing today and get `CoreConfig` over the wire; tier merging stays in one loader (fx-microprotocol's), whose callers are the harness and the two viewers. A test in each core repo pins "opens no config file"
- **fx-microskills:** the setup docs and the `fx-agents-install` skill say "edit `~$$/config.local.toml`", never `config.toml`; and it owns `fx-agents-install.py`, which places tier 1 (above)
- **A macrospace tier:** not now. The loader takes an ordered list of tier files, so adding `.macrospace/config.toml` (between tiers 2 and 3) is a list entry; decide it with fx-macroscope's own tiers (`20261111051145`), for one chain shape across the suite


## The order of work, per repo

Each step names what it waits for. Steps with the same dependency can run in parallel.

1. **fx-microprotocol (mitp)** --- waits for nothing:
   - the tiered loader over an ordered list of tier files (no classes)
   - the merge rules above: tables, scalars, value lists, the rule order, env rows and `unset`, the rule-path expansion by tier
   - `api-key` and the reserved env names refused in every tier; the microspace-tier restrictions dropped from the shared loader
   - the header helper: parse `# fx-microharness <version> shipped defaults, sha256 <hash>` and say unedited, edited or no header (for the harness; the installer reimplements the few lines in Python)
   - `load_toolbox_chain` keeps its signature, so its callers only rebuild
   - release
2. **fx-microharness (miha)** --- waits for mitp's release:
   - load through the tiered loader; drop `microspace_inference`'s restrictions and the required `allowed-providers`
   - `assets/defaults/config.toml` with the header written at build; the startup check and its warnings; `--init user` writes tier 1 and the `config.local.toml` stub
   - safe mode and anonymous sessions restated in tiers
   - the ship step adds `config.toml` to the release archive
   - docs: functional and technical design, and a config reference listing every key with its kind and default (generated from tier 1's file, so it can't drift)
   - release
3. **fx-microtoolbox (mito), fx-macroharness (maha)** --- wait for mitp's release: rebuild on it (their viewers read the chain); no code change expected. Release
4. **fx-microloop (milo), fx-microclaude (micl)** --- wait for mitp's release: the mitp bump, and the "opens no config file" test. Release when convenient
5. **fx-microskills (misk)** --- waits for miha's release (it needs an archive with `config.toml` in it to test against):
   - `fx-agents-install.py` places tier 1 by the rule above (written, replaced when unedited, kept and reported when edited or headerless)
   - the setup docs and the `fx-agents-install` skill point at `config.local.toml`
   - release
6. **the user** --- after misk's release: `install-release` (or fx-agents-install) now refreshes tier 1 on every release; then, as he wants them, per-project overrides move into microspace files

**The tests that prove it:**
- **Merge rules (mitp):** one table-driven test per kind (table, scalar, value list, rules, env, `unset`) across all tiers; the rule-chain order 4, 3, 2, 1; rule-path expansion by tier (a tier 3 `HOME` doesn't move a tier 1 deny)
- **No boundary:** a provider table, `python-path` and `[agent]` accepted in tiers 3 and 4; `api-key` and the reserved env names refused in every tier, with a message naming the tier
- **Tier 1 (miha):** the header written at build matches the body; unedited, edited, headerless and other-release files each give their warning (or none); a missing one loads the binary's copy; `--init user` writes it, `--force` refreshes it
- **The installer (misk):** missing written; unedited replaced; edited and headerless kept and reported
- **Back-compat:** a pre-tiers `config.toml` (no header, no tier 2) gives the same frozen `Config` as today's loader, over the existing config test corpus
- **Safe mode:** each broken tier left out and recorded; rules never looser than tier 1 plus the microspace template
- **Anonymous:** tiers 3 and 4 never read, even when present
