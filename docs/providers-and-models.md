# Providers and models: design

Status: **built** in fx-microharness (backlog item 20261026204756, step two; the one change set, released as one minor); mitp's docs-only step one is arch's. the user's decision, 2026-11-16: a **provider** is only an endpoint and its credentials; the **model** is a setting of its own, with a `/model` command, pinned per conversation as the provider is; the old names such as `claude-code-opus` keep working as shorthands for a provider-and-model pair.


## Today

- **One table does both jobs.** `[inference.providers.<name>]` carries the protocol, endpoint, auth, quirks and the `model` id; `claude-code-opus` and `claude-code-sonnet` are two tables for one endpoint, `anthropic-haiku`, `-sonnet` and `-opus` three, and `fireworks-glm` and `fireworks-glm-flash` two
- **The name is the key for everything:** the config pick (`[inference] provider`), `allowed-providers`, `--provider`, `/provider`, the conversation pin (`meta.json` `provider`), the credentials section (`[inference.providers.<name>] api-key`), the `{PROVIDER}` prompt and tab-title token, the wire's `provider-changed.name` and `prompt.provider`, the record's `session` entry `provider`, and the usage log's `provider` column (with `model` beside it, from `ApiProvider.model`)
- **The model is not switchable on its own:** changing model means changing provider, which also re-binds a credential and, for Claude Code, restarts the claude core (`cores::link::run_key` already restarts it when the model or effort changes)


## The shape

- **Provider:** a table with a `protocol`. It holds the endpoint (`api-url`, `auth`, `headers`, `fireworks-session-affinity`) and the defaults for its models. Its credentials are `[inference.providers.<provider>] api-key`, as now
- **Model:** a named entry under its provider, `[inference.providers.<provider>.models.<name>]`. The name is what a human types (`opus`, `sonnet`, `glm`); its `id` is what goes on the wire (`claude-opus-5-5`). It may set the per-model settings (below)
- **Shorthand:** a table with a `provider` key instead of a `protocol`: `provider = "<provider>"`, `model = "<model name>"`, and optionally per-model setting overrides. It is a name for the pair, so every old name (`claude-code-opus`) stays valid wherever a provider name is taken
- **One namespace:** providers and shorthands share it (they are all tables under `[inference.providers]`), so `/provider`, `--provider`, `allowed-providers`, the pin and `[inference] provider` take either. A table that has both `protocol` and `provider` is an error
- **Binding:** what the harness holds when a session runs is a (provider, model) pair, resolved to the settings that go to the core. `ApiProvider` (the type sent to the micro core) does not change


## Config

```toml
[inference]
provider = "claude-code"       # a provider, or a shorthand (then it fixes the model too)
model    = "sonnet"            # optional: a model of that provider; unset, the provider's default-model

[inference.providers.claude-code]
protocol      = "claude-code"
default-model = "sonnet"       # optional when the provider has one model

[inference.providers.claude-code.models.opus]
id     = "claude-opus-5-5"
effort = "medium"

[inference.providers.claude-code.models.sonnet]
id     = "claude-sonnet-5-5"
effort = "high"

[inference.providers.claude-code-opus]   # a shorthand: the old name, now a pair
provider = "claude-code"
model    = "opus"
```

- **Which keys go where:** `protocol`, `auth`, `api-url`, `headers` and `fireworks-session-affinity` are provider-only (an error in a model or a shorthand); `id` is model-only; `display-name` goes on a provider or a shorthand, never a model. Every other existing provider key (`effort`, `anthropic-effort`, `openai-reasoning-effort`, `anthropic-max-tokens`, `anthropic-thinking`, `openai-service-tier`, `compact-at-tokens`, `prompt-cache-ttl`, `prompt-cache-points`, `idle-compact`, `idle-compact-min-tokens`, `cold-resume-min-tokens`) may be set on the provider (a default for all its models), on a model, and on a shorthand; the most specific wins: shorthand over model over provider. The protocol guards and value checks run on the merged result, as they do on a table now; a claude-code provider keeps its shorter key list; a Claude model (claude-code or anthropic-messages) must resolve an effort from its model, its tier or its provider, or the config is an error
- **`prompt-cache-points`** (112645): `0`, `1` or `2`, how many of a new session's group blocks the core marks for the prompt cache; a claude-code table may set `0` or `1` only, since Claude Code refuses 2 and one refusal breaks every later request of the session (a larger value is a startup error naming the key)
  - allowed on every provider, a claude-code one's shorter key list included, and checked at startup like `prompt-cache-ttl`
  - sent to the core as `cache_points` in `configure`; unset it is left out, and each core keeps its own default
  - `0` turns marking off for new sessions; the layout is still the new one, so it costs no extra cold write
  - an edit to `config.toml` and a restart of the affected agents switch it
- **The default model:** `default-model` on the provider; with exactly one model it needs none; with several and none named it is a startup error that names the provider. `[inference] model` sets the config chain's pick of model for the picked provider (a model the provider lacks is a startup error, naming the file); next to a shorthand in `[inference] provider` it overrides the shorthand's model
- **The tiers:** nothing new. Tables merge key by key across the four tiers, so a local tier can add a model to the shipped `claude-code` provider, change one model's `effort`, or override a setting of a shorthand
- **Shipped defaults:** tier 1 moves to providers `anthropic`, `claude-code`, `fireworks` and `z-ai`, with their models, plus a shorthand for every name it defines today (`anthropic-haiku`, `anthropic-sonnet`, `anthropic-opus`, `claude-code-opus`, `claude-code-sonnet`, `fireworks-glm`, `fireworks-glm-flash`, `z-ai-glm-flashx`). The shipped pick stays `claude-code-sonnet`
- **The single-model table:**
  - a table that has a `protocol` and a `model` (the shape of every table today, in a user's own tier too) is a provider with that one model, named by its model id, and the table's name is also the shorthand for that pair: nothing to change, and it takes `models` and `default-model` later if wanted
  - a partial override of a shipped table (`[inference.providers.anthropic-opus] anthropic-effort = "high"`) merges by table path onto the shipped shorthand of that name, so it still works: the key overrides the pair's setting
  - a legacy table and a shipped shorthand cannot clash, as a later tier's key-by-key merge makes them one table: a `protocol` (and `api-url`, and the rest) set in a table that the shipped tier defines as a shorthand is an error that says what to do (rename the table)
- **`allowed-providers`:** unchanged in syntax, and every name must still be defined. A provider name allows all its models; a shorthand name allows that pair only. A binding is allowed when its provider is listed, or a listed shorthand names the same pair. So `["fake", "claude-code-sonnet"]` still allows sonnet and refuses opus, whether it is asked for by `/provider claude-code-opus`, `/provider claude-code` plus `/model opus`, or `--model opus`. No `allowed-models` key
- **Credentials:** a binding's key is looked up in `credentials.toml` under the shorthand it was asked for, then the provider; a section under the shorthand (`[inference.providers.anthropic-opus] api-key`) is one key for that pair, and `[inference.providers.anthropic] api-key` is the new, one-key form. `--save-emergency` still reads `anthropic-opus`'s key, which is found under that name, and the emergency copy's config picks that shorthand
- **Name clashes:** a model name needs to be unique in its provider only; a provider or shorthand name that clashes with another is impossible (one table, one name), and a shorthand naming a missing provider or model is a startup error naming the table and file
- **Unknown keys:** `config::unknown_keys` and `PROVIDER_KEYS` learn `provider`, `models`, `default-model`, `id`, and the `[inference] model` key; the did-you-mean hints cover them


## Naming a binding

The **label** is the one string the front ends, the record and the usage log show for a binding (the `ApiProvider.name` the core receives, the wire's `provider-changed.name` and `prompt.provider`, the `session` entry's `provider`, `{PROVIDER}`):

- the shorthand's name when the binding is the pair of a defined shorthand (so a session on `claude-code` and `sonnet` still reads `claude-code-sonnet`, as today's prompts, tab titles, usage rows and replays do)
- otherwise `<provider>/<model name>`, e.g. `anthropic/opus`; a legacy single-model table is its own shorthand, so it keeps its own name

Rules that follow:

- the label is a display string only; the harness keeps the (provider, model) pair as its own state (`config::inference::Binding`) and never parses a label back, so the places that use `provider().name` as a key today (`api_key`'s message and credentials section, `reapply`'s comparison, the claude core's `run_key`) move to the pair
- `[session: ...]` keeps its form, `[session: fx-microharness v1.65.0 (macos/aarch64), provider LABEL (MODEL-ID)]`, with the wire model id in the brackets, as now
- the missing-key notice, `--check`, the `/provider` replies and the switch errors name the provider and the model

The **display name** is the provider's name a person reads, sent beside the label as `provider-changed.display_name` ([protocol.md](protocol.md#provider-changed)):

- `display-name` on a provider's table, a non-empty string; a shorthand may set its own, which wins over its provider's
- without it, the protocol's: "Claude Code", "Anthropic API", and "OpenAI API" for chat completions at `api.openai.com`; any other host has none
- the shipped `fireworks` and `z-ai` set "Fireworks" and "Z.ai"
- `provider-changed.model` carries the model's wire id beside it


## Commands

**`/provider [name]`** (bare, it lists; with a name it switches and pins, as now):

- **Bare:** the providers (a name or a unique fragment is taken), each with its models in brackets, then the shorthands with their pair (`claude-code-opus -> claude-code opus`); marks as now (active, pinned, not installed, not in allowed-providers). Today's lines for the old names keep their shape under the shorthands heading
- **With a name:** providers and shorthands match together, an exact name first, then every word as a fragment, one match only (`resolve_provider_name_in`), so `/provider claude-code` stays exact while `/provider claude` is ambiguous between the provider and its shorthands
- **A provider:** the binding takes the conversation's model pin when the provider has a model of that name (aliases such as `opus` carry across `claude-code` and `anthropic`), else the provider's default model; the pin is written as `provider` plus `model` (only when a model was pinned), and a model pin the provider lacks is dropped, with the reply saying so (`[provider: anthropic (claude-opus-5-5) --- pinned; model 'x' is not in anthropic, using its default 'opus']`)
- **A shorthand:** the pair is fixed by it; the pin is written as the shorthand's name alone and any model pin is cleared, so the pin of an old conversation reads as before
- the reply keeps today's shape: `[provider: LABEL (MODEL-ID) --- pinned to this agent; /provider default returns to the config default]`, plus the core-switch sentence when the core changes

**`/model [name]`**:

- **Bare:** the active provider's models, one per line, each `  NAME  (MODEL-ID)` with `  <- active`, `  <- pinned to this agent` or both, and `  (default)` marked, the way `/provider` lists
- **With a name:** a full name or a unique fragment among the active provider's models (`resolve_provider_name_in` over the model names); a word that is no model's name or id and looks like a model id (no spaces) is taken as a free id: it goes to the endpoint as given, on the provider's own settings, is pinned like any model, and the reply says it is not in the config. It re-binds, pins the model, and replies `[model: NAME (MODEL-ID) --- pinned to this agent; /clear-model returns to the provider's default]` (with `not in the config for PROVIDER: sent to the endpoint as given, on the provider's own settings;` before `pinned` for a free id). When the conversation is pinned to a shorthand, the pin becomes the shorthand's provider plus the new model (the shorthand named a pair, and the pair has changed)
- **Checks:** the allowed-providers rule above; the claude core installed when the provider is claude-code; a missing key; a refusal leaves the session on its binding, as `/provider`'s does
- **The claude core:** a model or effort change restarts it (`run_key` already keys on both), and a change mid-turn by the model's `model` tool waits for the turn's end, as a core switch does: `crosses_cores` grows `model` and `clear-model`, and treats any claude-code change of pair as crossing

**`/model default`** (old name `/clear-model`): removes the model pin; the model becomes the provider's default (or the shorthand's pair, if the provider pin is a shorthand: then there is no model pin to clear and the reply says so). **`/provider default`** (old name `/clear-provider`) removes both pins, back to the config chain's provider and model.

Both new commands are unsafe slash commands (the human's y/N on an agent's call of the tool), like `/provider`, and join the `completions` the `hello` carries (a front end reads that list, so none changes).


## The pin

- **Where:** `meta.json`, the same file and version 2: `provider` as now, and a new optional `model` (a model name of that provider). `microharness-convos`'s `Meta` gains `model: Option<String>` (additive); a reader that does not know it keeps it (`Meta::other`), and an old harness reading a new pin sees a provider and ignores the model
- **Old pins:** `provider = "claude-code-opus"` stays valid and is never rewritten on read: it resolves through the shorthand to `claude-code` and `opus`. Only a user's `/model`, `/provider` or `/clear-model` rewrites it, as above
- **Precedence:** the launch flags over the pin over the config chain, now per part: `--provider` over the pin's provider; `--model` over the pin's model; a part that no flag, pin or config sets falls to the next level. The pin's model applies to whichever provider results when that provider has a model of that name; otherwise the provider's default, with a warning notice (the shape of `stale_pin_notice`), and nothing is rewritten
- **A stale pin:** a model name the provider no longer has, or a `model` with no `provider`, runs on the default with that notice, never an error mid-session
- **The record:** the `session` entry keeps its fields; `provider` carries the label, which names the pair. `model` is not added as a field (a typed `Body::Session` is matched by name in other builds; see the origin precedent in microprotocol's docs/line-origin.md)


## Command line

| Flag                               | Today                                                                     | Change                                                                                                                                                                          |
| ---------------------------------- | ------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `-p`, `--provider NAME`            | a provider table name or a unique fragment                                | a provider or shorthand name or a unique fragment, among both; `claude-code` and every old name resolve as before                                                               |
| `-m`, `--model NAME` (new meaning) | with `--safe-mode --provider-url`: the endpoint's model id                | a model name of the resolved provider, or a free id (sent as given), over the pin and the config's pick; with `--provider-url` (safe mode) it stays the endpoint's raw model id |
| `--provider-url URL`               | safe mode only, with `--model`                                            | unchanged: safe mode only, and `--model` must come with it                                                                                                                      |
| `--check`                          | lists provider resolution and the key                                     | also lists the resolved model and its id; a bad `models` table or default is a degradation or an error as a bad provider table is                                               |
| `--export-env`                     | takes `-p`                                                                | takes `--model` the same way                                                                                                                                                    |
| `--usage [--json]`                 | account-level usage, by source; names no provider                         | unchanged                                                                                                                                                                       |
| `--safe-mode` (the fallback chain) | the configured provider, else the first that works, else `--provider-url` | the configured pair, else each provider's default model in name order (shorthands are skipped, as they repeat a provider's pairs), then the endpoint                            |
| `--save-emergency`                 | copies the `anthropic-opus` key                                           | unchanged (found under the shorthand's name, see credentials)                                                                                                                   |

Short `-m` is new and free today. The old error "--provider-url and --model go with --safe-mode" becomes "--provider-url goes with --safe-mode and --model".


## Tiers

- A provider's `tiers` table maps a tier name to one of its models, and `[inference] tier` is the config's tier; an agent that pins a tier follows `[inference] provider`
- A model pin wins over a tier, and `[inference] model` outranks `[inference] tier` on the config's own provider
- The whole design is in [model-tiers.md](model-tiers.md)


## Who else it touches

None of this needs a wire type or a core protocol change: the label rides in the strings that carry the name today, `ApiProvider` is unchanged (its `name` is the label, its `model` the wire id), and `CoreConfig` is unchanged.

| Program                      | Must it change?                                                                                                                                                                                                                              |
| ---------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| milo (fx-microloop)          | No. It takes the `ApiProvider` in `configure` as before and writes `provider` (the label) and `model` (the id) in the usage row. Its docs say `name` is the credentials key: a comment fix only, no code                                     |
| mitp (fx-microprotocol)      | No code. Docs: `ApiProvider.name` is a label, not a credentials key; `meta.json` gets the optional `model` (segment-format.md); `provider-changed`, `prompt` and `session` doc comments say their string is a label. No `CORE_PROTOCOL` bump |
| microclaude                  | No. It takes `--model` and `--effort` on its command line from the harness, and reads `provider` strings of `session` entries to name the providers it missed; labels read as names there                                                    |
| maha (fx-macroharness)       | No. It relays `provider-changed.name` as a string and keeps `meta.json` (preserving unknown keys), so `model` passes through; it needs the convos crate's `Meta.model` only if it wants to show it                                           |
| mics (fx-microscope)         | No. `{PROVIDER}` is substituted from `prompt.provider` and `set_provider(name)` from `provider-changed`; a label such as `anthropic/opus` is just a longer string. It reads `meta.json` through the convos crate (the new field is additive) |
| macs (fx-macroscope)         | No. It shows the strings the wire carries; the tab titles and prompts take the label                                                                                                                                                         |
| isos (fx-isoscope)           | No. It reads `usage_limits` from `provider-changed` only; names are display                                                                                                                                                                  |
| nmcp (fx-nanomcp), nanovisor | No. Their microspace configs only set `allowed-providers = "all"`                                                                                                                                                                            |
| the front ends' completion   | No. `/model` and `/model default` arrive in `hello.completions`                                                                                                                                                                              |

- **The model on its own:** `provider-changed` carries an optional `model` and `display_name` since mitp v7.17.0 (see [Naming a binding](#naming-a-binding)); `prompt` and the `session` entry do not
- **A downgrade** (an older harness opening a conversation or reading a config the new one wrote) is not supported beyond what falls out: an old pin still reads; a new config's unknown keys are refused with the usual message


## Steps and versions

1. **mitp (docs only):** the comments and docs listed above; tagged on arch's schedule, with no change a consumer must take
2. **fx-microharness, one minor release:** `microharness-convos` `Meta.model`; `config::inference` (provider, model and shorthand tables, `Binding`, the label, the credentials lookup, allowed-providers over pairs, unknown-key checks); `conversation::providers` (the pin, `/provider`, `/model`, `/clear-model`, `crosses_cores`); `--model`; `--check`, safe mode and the emergency copy; the shipped defaults; `docs/config-reference.md`, `functional-design.md`, `technical-design.md`, the crate README; tests, including a config-compat test over today's shipped tier 1 and the user-config shapes above, and the `/provider` goldens
3. **Nothing else must follow.** maha and mics may bump the convos crate when they want `Meta.model`; the optional wire fields are a separate, later item, decoders first
4. **Breaking?** No. The config gains keys, the old names and pins keep working, and no wire type or exit code changes; the `Meta` struct grows a field (a caller that builds one by listing every field must add it, as with any additive struct change in the crate)


## Decisions

the user's answers (2026-11-16) to the questions the design left open, as built:

- **Free model ids: yes.** `/model` (and `--model`) takes a name that is not in the provider's `models` as a raw model id: it goes to the endpoint as given, is pinned like any other, `/model` says it is not in the config, and the provider's own settings apply (no per-model settings exist for it). A free id is also accepted as `default-model`. The allowed-providers rule still judges the provider
- **The label for a custom pair:** `provider/model` (e.g. `anthropic/opus`) when no defined shorthand names the pair; a front end that wants the parts reads the optional wire fields above
- **`/provider` carries the model across providers:** when the new provider has a model of that name (by name), else it runs its own default; the reply says which (`; model 'opus' carried over`, or `; 'x' is not a model of P, so it runs D`). A shorthand names its own model, so nothing is carried
