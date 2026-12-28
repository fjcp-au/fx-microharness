# The agent's home and its own shells

Design: fx-agents-arch's `2026-11-27-agent-home-design.md`, `2026-11-27-agent-own-shells-design.md` and `2026-11-27-agent-packages-design.md`. This is miha's side of them.


## Home

- **What it is:** the folder that owns the agent's package (`<name>.agent/`, `docs/agent-packages.md` in fx-microprotocol), by `locations::package_owner`
  - that is the package's folder, or the folder above it when that is named `agents`
  - a file agent's home is the directory that holds its file, since the package sits beside the file
  - nothing is stored for it: moving the package (a `git mv`, a pull) moves the home
- **A new folder agent's package** is made in its home's `agents/` folder, so its home stays the folder above
  - under `.microspace/` it is made in the folder itself, since the scan skips `.microspace/agents`
- **There is no `/home`:** an agent changes its home by moving its package, and the harness finds the package again by its stamp at the turn's end (`conversation::follow_package`)
- **A package moved between turns** (by FXMacroscope's panel, the Finder or a shell, while the agent is idle or asleep) is found the same way at the next turn's start, before the turn writes anything (`conversation::follow_package_at_turn_start`)
  - a working directory at the old home, or one that is gone, moves to the new home; one chosen elsewhere stays
  - it looks only in the agent's own microspace: a package moved to another one isn't found, so the turn's first write is refused, and the macro harness restarts the agent there
  - a turn cut off by such a move says so at the restarted agent's next turn: `[moved: the turn before the move wasn't saved in full]`, before its `[resumed: ...]` line
- **`--home DIR`** (and `start-agent`'s optional `home`, sent as the wire's `home`; the harness validates it against the target microspace) is the home of a new agent (its package is made in that folder's `agents/`), checked as `--cwd` is; it has no meaning for a resumed agent, which keeps its own. An anonymous folder's agents keep their packages in the state dir, so their home is the root
- **A start or a resume** puts the agent at its home, unless the launch gave `--cwd`, which outranks it for that start. A home that is gone puts it at the root
- **An old agent's `home`** (from before the packages) is read only by the migration, which makes it the folder the package is made in, and never written again


### The return at the end of a turn

- **As every turn begins**, `link::turn` follows a moved package (above), then notes the working directory (`workdir::turn_started`)
- **As every turn ends**, however it ends (answered, interrupted, failed), `link::turn` calls `workdir::return_home`: when the turn moved the working directory off where it began, and it isn't the home, it is set to the home and announced (`cwd-changed`)
- **The human's `$ cd`** between turns stands until he moves again: a turn that leaves the directory where it found it is not undone. The agent's own `cd`s are undone as before
- **A restart is the one exception to "never mid-turn":** `/restart` drops `--cwd` (and `--home`), so the new process starts at home, wherever the agent was; the turn line says where it is
- **The landing is checked as a `cd` is:** the home must be a directory that, its symlinks resolved, is inside the microspace; a package folder swapped for a link out of it, like a home that is gone, lands at the root
- **A home that is gone:** the agent returns to the root; `follow_package` runs first, so a package that only moved is found and its new folder is the home
- **Config:** `[harness] return-home` (default `true`); `false` leaves the working directory wherever the turn left it
- **The next turn says so,** once: `[cwd: $/ (home); back from $/docs/ at turn end]`


### What the AI is told

- **The turn context's last line:**
  - at home: `[cwd: $/ (home)]`
  - elsewhere: `[cwd: $/docs/ (home $/)]`
  - just taken home: `[cwd: $/ (home); back from $/docs/ at turn end]`
  - home gone: `[cwd: $/ (home $/gone/ missing)]`
- **`MICA_HOME`:** the home as an absolute path, beside `MICA_AGENT` in the environment `conversation::env_vars` gives every tool, script and core, so `cd "$MICA_HOME"` goes home from any shell. Under the macro harness, which runs the shells, it sends the same variable with each command (the toolbox, mito 1.128.0, puts it in that command's environment). In the long-lived toolbox of the micro core the variable is the home at its start: each `exec` carries the home as it is now (`home`, as it carries `agent`) for a toolbox to take, and until one does, it may lag after the package moves; the prompt's form `cd "${MICA_HOME:-$MS}"` falls back to the root when the variable is empty (an older toolbox)
- **The system prompt** says only the mechanics: where the home is shown, that the harness takes the agent home as a turn ends, `cd "$MICA_HOME"`, and that the home is the package's owner (its folder, or the one above an `agents/` folder), so moving the package moves it. The policy is the user-level `AGENTS.md`'s


### For front ends

- **`cwd-changed`** carries `home` always (`.` for the default at the root)
- **`start-agent`** on the wire carries the optional `home`


## Own shells

- **The harness keeps each agent's own shells** and routes `run-shell` to the agent's own shell by default
- **The names come from the ids** (the shell names design, backlog items 042542 and 141117): the first of a kind is plain, and a later one has its number
  - shell `1` is `sandboxed`, shell `N` after it is `sandboxed-N`, and `!` is `unsandboxed`
  - the old names `sandboxed-1` and `unsandboxed-1` still reach the first of each kind
  - A shell the agent named (`name`) shows its label instead
  - miha works the name out itself, so the wire is unchanged: see [tools-design.md](tools-design.md), the shells' names
- **What miha does:** it words the tool descriptions for it, and a result's `shell:` row shows the shell's label, else its derived name, which `shell-wait` and `shell-interrupt` take
- **The descriptions** change only when the toolbox holds the agent's shells:
  - `run-shell` says the shells are the agent's own, `sandboxed` first, then `sandboxed-2` when it is busy
  - `name` names a shell for a long job, a server or a watch
  - a call with `unsandboxed` true runs in the agent's own unsandboxed shell, `unsandboxed`
