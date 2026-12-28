# The emergency provider

What this covers: switching an agent to a second, API-billed provider when Claude's usage is limited (or when the human chooses), and back; its key, commands, record marks, gate and notices.
What it leaves to others: the wire types (`microprotocol::emergency_provider`, fx-microprotocol), the limit states ([context-and-usage-design.md](context-and-usage-design.md)), the macro harness's own switching (maha), and the frozen `mics-emergency` copy ([functional-design.md](functional-design.md#emergency-mics)), which is unrelated.


## The key

- **`[inference] emergency-provider = "fireworks"`** names a provider table; the shipped defaults set it, and nothing switches until `/emergency-on`
- **`[inference] emergency-tier = "small"`** (110709) is the tier agents run on while on the emergency provider; the shipped defaults set it
  - It beats the agent's model pin, tier pin and role tier while the override stands, so a `large` agent does not get the provider's biggest model
  - Switching back needs nothing extra: the override never touched the agent's own pins, so `/emergency-off` returns its own tier, model and provider
  - Unset: the agent keeps its own tier, as before; a name no provider maps is refused at load
  - `/tier` is not refused while on: a tier change is not a security matter, and the emergency tier still decides the model until the switch back
- **A config that names no table,** or a Claude Code one, is refused at load, naming the file
- **`--set-default-provider`** (at either level) leaves switched agents alone, and its report lists them under "these will not follow" (agents of the old store and of `*.agent` packages alike, as are the pinned and tiered ones)


## The commands

- **`/emergency-on` and `/emergency-off`** take no argument (this agent), a NAME, a `CODE/NAME` address, or `all`; any target but this agent needs FXMacroscope
- **`emergency-on` asks the human's y/N** when an agent calls it (014303): the harness keeps the user's rule "only on my word", so at night it waits for him
- **`emergency-off` runs at once:** leaving the paid provider costs nothing
- **the user may change either** with the `[tools] ask` and `allow` lists ([config-design.md](config-design.md#slash-command-gates))
- **The agent asked switches itself here:** `/emergency-on all` (or one naming this agent) switches this agent at once, with no wait on the macro harness, then asks maha for the others only; the wire has no "all but the asker", so for `all` maha's answer also covers this agent (it reports `already`). Naming others without a harness offering `emergency` switches nothing, this agent included
- **Nothing switches by itself:** the next turn runs on the new provider; a working agent switches after its turn
- **`--emergency-on|off` decides from the record's latest mark**, not from `meta.json`: after a crash between the two it reports `already` and writes the override to agree
- **Outcomes** per agent: `switched`, `already`, `not-switched`, `refused` (the key is unset, or the provider cannot be bound); a refusal leaves the agent as it was
- **An inactive agent** is switched offline: `fx-microharness --emergency-on|--emergency-off --agent TARGET [--by WHO] [--json]`
- **The sandbox is what keeps agents from using the offline command on each other:** it writes the target's `meta.json` and record directly and checks nothing about who runs it (a `MICA_AGENT` test would only be a message, as an agent can unset it). No agent's shell writes another agent's folders: the built-in rules at the head of the sandbox chain (fx-microprotocol's, so a macro harness's shells carry them too) refuse every write in the old store, `$(microspace-config)/agents/`, and at or inside any `*.agent/` package, wherever the package sits, in a folder the microspace opens to writes or not, and whatever a config tier allows; the package folder's own path is refused too, so a package cannot be renamed away (to write its `conversation/` under another name and rename it back), replaced, or forged by a rename or a link onto a `*.agent` name; the patterns hold in any letter case ([sandbox-design.md](sandbox-design.md), tests in `microharness-config`). Reads stay allowed
- **Lines from origin `harness`** (maha's) pass a limited agent's hold, so a limited agent takes them at once


## The override

- **`meta.json` holds `emergency = {provider, since, by, limit?}`** while an agent is switched, and nothing otherwise
- **The record's marks are the truth:** `Body::Emergency` entries (on, off), written before `meta.json`; opening an agent reconciles `meta.json` to the latest mark
- **Segment version 2:** a segment opens at version 1 and is raised to 2 lazily, at the first emergency `on` mark, emergency compaction or emergency clear; a reader that knows only version 1 refuses a version-2 segment rather than misread it
- **The write order** is the mark first, then `meta.json`; if a crash falls between them, reconcile at the agent's start makes `meta.json` agree with the marks
- **The model** is the emergency provider's mapping of the emergency tier (when set), else of the agent's tier; a pinned model keeps its name when the provider has it and no emergency tier is set
- **While on:**
  - `/provider` and `/provider default` end the override first
  - `/model NAME` and `/model default` are refused
  - `/tier` and `/tier default` work, and take effect on the switch back (the emergency tier decides meanwhile)


## What the model is sent

- **On the emergency provider:** only the entries after the latest `on` mark, from the part's latest summary or clear
- **Back on the normal provider:** the whole segment, with the marks skipped and the summaries and clears applied
- **The agent is told** by an `== Emergency mode` section of its system prompt (provider, who, when); the user sees a harness-voice notice at each switch


## The cold-resume gate

- **The first emergency turn** has no gate: its context starts at the switch
- **The first turn back** is sized by the whole resend, not by `cache.json`, and `cold-resume-unattended` never answers it; a missing `cache.json` (an emergency clear or compaction drops it) counts as the first turn back when the latest mark is `off`
- **Later emergency turns** use the usual test ([context-and-usage-design.md](context-and-usage-design.md))


## Limits

- **A limited agent that is switched** loses `limited.json`, leaves the resume queue and has its held mail released
- **`/emergency-off` while the limit still holds** puts the agent back on hold under the recorded limit
- **`/provider`, `/model` or `/tier` that moves the agent off the limit's provider** lifts the limit the same way, typed or sent by another agent (docs/agent-command.md)
- **The emergency provider running out of credit** is a `credit` limit marked `emergency`, so it is not taken for Claude's
