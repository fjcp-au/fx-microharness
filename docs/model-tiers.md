# Model tiers: functional and technical design

The design of record is fx-agents-arch's `docs/2026-11-27-model-tiers-design.md`; this is what the harness does.

## What a tier is

- **A tier is a name for how capable a model an agent needs**, the same across providers: `large` (Opus), `medium` (Sonnet) and `small` (Haiku) ship, and any name works
- **Each provider maps the tiers it has to its own models** in a `tiers` table under `[inference.providers.<provider>]`: `tiers = { large = "opus", medium = "sonnet", small = "haiku" }`; a value names one of the provider's `models`
- **A tier may name an effort too:** a value is `{ model = "opus", effort = "high" }`; shipped, `large` is Opus on `medium`, `medium` Sonnet on `medium`, `small` Haiku on `low`, on Claude Code and the Anthropic API
- **Which effort a model runs on, most specific first:** the model's own table (`effort` and the like) wins; then the effort of the tier the agent runs it through; then the provider's. A model asked for by name (`/model`) is not run through a tier, so the tier's effort doesn't apply. A Claude model (Claude Code or the Anthropic API) with no effort from any of the three is a config error, naming the model and the file. `/tier`, and a `/provider` reply, say the effort a tier gives (`opus, effort high`)
- **A provider may leave a tier out:** an agent on that tier then runs the provider's `default-model`, and a notice says so
- **`[inference] tier` is the config's tier**, the one an agent runs unless it pins another; `[inference] provider` is the config's provider
- **`[inference] model` outranks `[inference] tier`** when the provider is the config's own

## What an agent pins

- **Nothing:** it follows the config: the default provider, on the default tier
- **A tier** (`/tier NAME`, `--tier NAME`, meta.json `tier`): it follows the config's provider, on that tier's model
- **A provider or a shorthand** (`/provider NAME`): it stays on that provider, and no config move reaches it; a shorthand gives its fixed provider and model
- **A model** (`/model NAME`): it wins over any tier

Resolution, first match winning:

1. the launch's `--model` (with `--provider`)
2. the agent's model pin
3. a shorthand's fixed pair
4. the agent's tier pin, else its role's tier ([roles.md](roles.md)), mapped by the provider (an unmapped tier gives the provider's default model, and skips the config's model)
5. `[inference] model`, when the provider is the config's own
6. the config's tier, mapped by the provider

## Commands

| Command                                          | Does                                                                                                                                                                                   |
| ------------------------------------------------ | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `/tier [name\|default]`                          | bare: list the tiers with the active provider's model for each; with a name: pin the tier, drop the model pin; `default`: remove the tier pin (the role's tier, if any, applies again) |
| `--tier TIER`                                    | a launch flag that pins the tier on a new agent (a starting flag, like `--pin-model`); maha passes it                                                                                  |
| `--set-default-provider NAME [--macrospace DIR]` | set `[inference] provider` for every agent that follows the global default, or a macrospace's own (see below); listed in `fx-microharness --help`                                      |
| `--unset-default-provider [--macrospace DIR]`    | remove that level's `[inference] provider`, so the broader level applies again (see below)                                                                                             |

- `/provider NAME` on an agent that pins a tier keeps the tier and pins the provider
- `/provider default` clears the provider and model pins and keeps the tier pin
- `/default-provider` is gone (3.49.0): it is refused with a pointer to `--set-default-provider`
- `--set-default-provider` refuses a shorthand (one model, not a provider) and a provider outside `allowed-providers`

## The default-provider switch

- **Two levels (150511):** with no `--macrospace` it edits the user's `$(user-config)/microspace.local.toml`, the global default; with `--macrospace DIR` it edits `DIR/.macrospace/microspace.local.toml`, that macrospace's own default, which wins over the global one
- `DIR` must hold a `.macrospace/` folder and not be the scratch macrospace, which has no level of its own
- **No microspace is needed:** the commands run from any folder (a plain folder is opened as an anonymous session, which reads the user's tiers)
- **`--unset-default-provider`** removes the key's line from the level's file and keeps the rest; a file that doesn't set it is said and left alone (exit 0)
- After an unset the report says what applies now and from which file; when a tracked file of the same level (`DIR/.macrospace/microspace.toml`) still sets it, it says so, since only a hand edit clears it
- **The report's first line names the level:** "global default provider: X (was Y)" or "default provider of macrospace NAME: X (was Y)"; `was` is that level's own value
- **At the global level** a macrospace with a default of its own is listed under "these will not follow", with its file
- It edits one key, `[inference] provider`, keeping the file's comments and order; a file with no `[inference]` table gets one, and a missing file is made
- The edit is checked by parsing the result before it is written (a temporary file, then a rename)
- Every running agent notices the file's new modified time as its next turn begins, reads the tier files again, and re-resolves: it moves with no restart, and the core follows (`cores::link::reconfigure`) when the provider's protocol changed
- The report names what won't follow: agents that pin a provider, microspaces whose own `config.toml` or `config.local.toml` sets `[inference] provider`, and microspaces whose `allowed-providers` leaves the provider out; it also names the agents that will follow on a tier the provider maps no model for (they run its default model, a smaller one perhaps), and the config's own tier when the provider doesn't map it; it scans the microspace it runs in and its macrospace's

## The turn-start reload

- The config is frozen at startup, but `[inference]` is read through `inference::live` (`live.rs`): `refresh()` compares a signature of the tier files (modified time and length) and, on a change, loads the tiers again and swaps the live `Inference` in when its table differs
- `providers::refresh_at_turn_start` runs it at the head of `cores::link::submit_from` and calls `reapply` when `[inference]` changed
- A file that no longer loads is reported once, as a warning, and the session keeps what it had
- Every turn begins in `link::submit_from` (a typed line, a mail nudge, a restart's carry-on and a JSONL client's line, on either core) or `link::resend` (a bare Enter), and both call `follow_config` first, before the session line is built
- A config whose default provider is a shorthand (an old `microspace.local.toml` naming `claude-code-sonnet`) ignores tiers for the agents that follow it; a start notice says so and names the `--set-default-provider` to run

## The pin migration

- An agent that pinned one of the shipped shorthands (`claude-code-opus` and the like) before tiers existed is moved once, at startup, onto the tier that shorthand's model now maps to, only when the tier pin would run exactly the same provider and model through the agent's own chain (`resolved_from`, as `/tier` resolves it); only the exact shipped shorthands move
- **The migration never changes an agent's model or cost:** an agent whose chain names another provider (a `claude-code-opus` agent where the config's provider is an API one, an `anthropic-*` agent the human moved to the API on purpose) keeps its pin; it is marked migrated either way, with no notice
- meta.json then has `tier` and `pin-migrated: true` (written only when true; the file stays version 2), and the notice reads `[pin: claude-code-opus is now tier large on the default provider; /provider claude-code-opus pins it again]`
- An agent started with `--tier` is marked migrated at once, so nothing is migrated twice


## The rename of the tiers

The tiers were `large`, `small` and `tiny`; they are now `large`, `medium` and `small`, so the names follow Opus, Sonnet and Haiku and a tier means the same model on every provider that maps it. Nothing is done by hand: both kinds of pin move once, at the first launch.

- **An agent's pin** (meta.json `tier`): at its first start, `small` becomes `medium` and `tiny` becomes `small`, so each agent runs the model it ran before; `tier-renamed: true` (written only when true; the file stays version 2) marks it, so a `small` pinned afterwards (Haiku) is never renamed and a second start does nothing
- **The marker is written with every tier pin made since:** `/tier`, `--tier` (and `start-agent`'s `tier`) and the pin migration above; an agent with no meta.json yet gets it when its first pin is written
- **The config files:** a `tier = "small"` or `"tiny"` under `[inference]`, and the keys of a `tiers` table (in the block form `[inference.providers.NAME.tiers]`, the dotted form and the inline form), in the user's `microspace.local.toml` and the microspace's `config.toml` and `config.local.toml` are renamed the same way, once, before the config is read; comments and layout stay, and a start-up notice names each file
- **Once means once:** a renamed file ends with a comment line saying so, and `tier-names-migrated` in the user state directory lists every config file looked at, whether it existed or not; a file that is in the list or ends with the comment is never changed again, so a `small` written after the rename (Haiku) stays; a copy of a renamed file is not renamed twice
- **Which files:** every config file that can hold `[inference]` and that a person writes; the user's `microspace.toml` (tier 1) too when it was edited (a copy still as a release shipped it is left alone, since a reinstall replaces it, and says so in its own start-up warning); the macrospace's files (`macrospace.toml`, `macrospace.local.toml` and `$(macrospace-config)/config*.toml`) are of another format, which has no `[inference]`, so they are not looked at
- **A file is written safely:** it is read and replaced through a handle on its folder, never by its path: a link at the file is not followed (a start-up warning names the link and where it leads, the file is left as it is, and it is left out of the state file, so it is looked at again once it is a plain file); the new text goes to a new file with a random name (`O_CREAT | O_EXCL | O_NOFOLLOW`), with the old file's mode, and is renamed over the old one
- **A file is changed only if the result is checked:** the old and the new text are both parsed as TOML, and the new one is written only if it equals the old one with the tier names renamed (`inference.tier` and the keys of each provider's `tiers` table); a shape the line editor does not handle (`inference.tier = "small"` at the top of the file, a dotted `providers.x.tiers.small` inside `[inference]`, a table header inside a multi-line string, a `tiers` table where the new name is already taken) leaves the file as it is, with a start-up warning that names the old names to rename by hand; that file is listed as looked at, so the warning comes once, and a `small` put there by hand afterwards means Haiku
- **A file made later from an old copy** has no comment line, and its path is listed (or not yet existing when the list was made), so it is not renamed: a `small` written after the rename means Haiku
- **Safe mode** reads the config as it is and changes nothing
- **A notice** tells an agent its tier was renamed (`tier small is now medium, the same model`); the config files' renames are said at the start of the session, as a note (a file renamed) or a warning (a file left as it is)
- **The shipped defaults** carry the new names for every provider, and the default tier is `medium`; `claude-code` maps all three (`opus`, `sonnet`, `haiku`) and has no `tiny`

## The wire

- `provider-changed` gained `tier`: the resolved tier, when the binding's model came from a tier (`docs/protocol.md`)
- maha passes `--tier T` when it starts a new conversation (and drops the pin flags); an older maha ignores `tier` and pins the pair, which still works
- What an agent that is not running will start with (the same resolution, as a pure function of a microspace's files and a conversation's pins) is in [starts-with.md](starts-with.md)

## Where it lives

| Part                                        | File                                                          |
| ------------------------------------------- | ------------------------------------------------------------- |
| config keys, tier mapping                   | `microharness-config/src/config/inference.rs`                 |
| live `[inference]`, refresh                 | `microharness-config/src/config/inference/live.rs`            |
| `Meta.tier`, `pin-migrated`, `tier-renamed` | `microharness-convos/src/meta.rs`                             |
| resolution (`pick_for`)                     | `microharness-core/src/conversation/providers.rs`             |
| `/tier`, `/tier default`, migrations        | `microharness-core/src/conversation/providers/model_tiers.rs` |
| the rename of the config's tiers            | `microharness-config/src/config/tier_names.rs`                |
| the default-provider switch                 | `microharness-core/src/default_provider.rs`                   |
| shipped tiers                               | `microharness-config/assets/defaults/microspace.toml`         |

## Config keys

- `[inference] tier`: the config's tier name (shipped `medium`)
- `[inference.providers.<provider>] tiers`: a table of tier name to one of the provider's model names, or to a table of the `model` and an `effort` (`low`, `medium`, `high`, `xhigh` or `max`)
- `[inference] provider`: shipped default is now `claude-code` (was the shorthand `claude-code-sonnet`), which with `tier = "medium"` runs the same model
