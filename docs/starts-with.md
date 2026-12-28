# What an agent will start with


This covers the harness's resolution of what a start will run on: `microharness_config::config::inference::starts_with`, and the pure `Inference` methods that MICA's own start shares with it. It leaves out the wire type (`agents::StartsWith`, fx-microprotocol's `docs/starts-with.md`), how a front end draws it, and the tiers themselves ([model-tiers.md](model-tiers.md)).


## The function

`starts_with(root, &Meta, role) -> Option<StartsWith>`: for the microspace at `root`, a conversation's pins (`meta.json`) and its role (`agent.json`), both read by the caller, the provider, model, tier and Claude account a start there will resolve to.

- **The role's tier:** with no tier pin, the role's `[inference] tier` stands in for one (`with_role_tier`), read from that root's levels (`config::roles::levels_of`), as a start does ([roles.md](roles.md))

- **Pure:** no provider is started, no file is written, there is no network, and nothing in this process changes; the config session's `file_of` answers, the legacy-table notes, the live `[inference]` and the recorded account are all as they were
- **From the microspace's own files:** it reads that root's tier files (`tiers::read_chain`: the user's tiers 1 and 2, then the root's `.microspace/config.toml` and `config.local.toml`), not this session's frozen config
- **None, never the defaults:** a config file that does not load, no provider the config binds, a provider the allowed-providers refuse, a provider table that does not resolve, or harness-side settings (`compact-at-tokens`, `prompt-cache-ttl` and the like) the bind would refuse; the caller leaves the line out
- **Settings are checked twice:** parsing the chain checks every provider table, as a session's startup does, so one bad table gives none for every provider; `starts_with` also runs the bound provider's settings through the same check as the bind
- **Safe mode is not consulted:** the chain is read as a normal start reads it, so a session started in safe mode may resolve differently from the line; a front end that shows the line must know that
- **Credentials are not checked:** see "One resolution, shared"
- **No flags:** the start of an agent that is not running has no `--provider` or `--model`
- **The account:** the active one of `claude-accounts.json` (`microprotocol_util::claude_accounts`), on a claude-code provider only, and none for a lone `default`; a missing or unreadable record names none


## One resolution, shared

The precedence is `Inference::resolve` (the flags over the conversation's pins over the config chain) and `Inference::pick_for` (the model: the flag's, the pin's, the pinned tier mapped by the provider, the config's model, the config's tier mapped); a shorthand names its pair, so no tier moves it ([model-tiers.md](model-tiers.md), "What an agent pins").

- **MICA's start** (`conversation::providers`, `resolved_from`, `pick_for`) runs them on the live `Inference` and the launch's flags
- **`starts_with`** runs them on the `Inference` parsed from the root's chain, with no flags
- **The binding** is `resolve_binding_for`, as at a start, so the model name and the provider are the ones the session would report; credentials are not checked, so a missing API key does not change the line
