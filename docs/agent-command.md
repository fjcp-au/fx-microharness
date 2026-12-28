# Sending another agent a command

MICA's side of one agent sending others `/provider`, `/model` or `/tier`. The wire is fx-microprotocol's `docs/agent-command.md`; the design is fx-agents-arch's `docs/2026-12-06-agent-slash-commands-design.md`. The code is `agent_command.rs`.


## The asker

- **The command:** `/send-command AGENT... provider|model|tier NAME`; the tool `send-command` asks as the command it sends does (`provider` asks, `tier` and `model` don't, unless the user's `[tools]` lists say otherwise: [config-design.md](config-design.md#slash-command-gates)); one y/N covers every agent in the send
- **The arguments:** the last two words are the command (with or without its `/`) and its name; every word before them names an agent (`CODE/NAME`, or `NAME` in this microspace)
- **Refused before the y/N:** `all`, no agent, another command, or a name that is not one word of visible characters
- **Offered only under a harness that names `agent-command`:** elsewhere the tool is not listed, and the typed command says it needs FXMacroscope
- **The send:** an `agent-command` line to the macro harness; its `agent-command-result` answer is shown as a line for each agent (`sent`, or `not sent` and why)
- **No answer in 60 seconds, or a ^C:** only the wait ends; the notice says the command may still have been sent


## The target

- **The feature:** MICA names `agent-command-target` in `hello`'s `features`
- **The line:** the macro harness sends the command as a `harness` line with `by`, the asker's `CODE/STAMP`
- **The notice:** `[CODE/NAME sent /model opus]`, the sender looked up among the macrospace's microspaces (its `CODE/STAMP` when not found); the session log gets a `sent-command` entry
- **It runs as typed:** no y/N, and it starts no turn
- **Only this way:** a command in a line of any other origin but a typed one or the emergency line (a reminder, a starter's message, a `harness` line with no `by`) is not run; it reaches the AI as text, after a notice
- **It wakes nobody:** an away agent stays away, and a stop stays (the macro harness holds the stop)
- **Past the limit's hold:** a usage limit holds other `harness` lines, but not a sent command
- **The resume note** is the first `harness` line with no `by`, so a sent command is never taken for it


## The lift

- **A move off the limit's provider lifts the limit,** typed or sent, as the emergency switch does (docs/emergency-provider.md, Limits)
- **Off the provider:** a Claude subscription's limit holds only on Claude Code; a limit that names a provider holds only on it
- **What lifting does:** `limited.json` goes, the front ends get the bare `limit` event, and a notice says so; the session log's `limit-lifted` entry says `by: provider-move`
- **Nothing is resent:** the cut turn waits for the macro harness's resume, so the move starts no turn
- **The held lines wait too:** the lines MICA held while limited go only after the next line from the prompt that isn't a sent command, or the macro harness's resume
  - That line came through the macro harness, which gates it by its stop and pacer, so a sent command wakes no stopped, away or asleep agent
  - The emergency switch's lift still releases them at the next prompt
