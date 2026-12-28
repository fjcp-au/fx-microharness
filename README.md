# fx-microharness

<img src="docs/images/logo.svg" alt="microagent logo" width="128">

A minimal agentic coding harness. The command is `fx-microharness`
(also `mica`, and `fx-microagent` or `microagent`, its earlier names), run beside `fx-microtoolbox`, the tools and the sandbox authority, and `fx-microproxy`, the session proxy (each its own repo); the
state lives in `~/.config/fx-agents/`, `~/.local/state/fx-agents/` (the suite's folders: `fx-microagent` before 1.91.0, moved on the first launch)
and each microspace's `.microspace/`.

microharness doesn't run the LLM loop itself: it spawns a **core** per
agent (an agent is a conversation and what runs it, one thing, active or inactive; this repo's code, storage and commands still say "conversation" and "session") and speaks the core protocol to it ([core-design.md](docs/core-design.md); the wire itself is fx-microprotocol's [core-protocol.md](../fx-microprotocol/docs/core-protocol.md)).
The cores live in their own repos, checked out beside this one:

- **fx-microloop** (`fx-microloop`): the loop against an LLM API provider.
  The default core.
- **fx-microclaude** (`fx-microclaude`): drives the Claude
  Code CLI on your subscription (`fx-microharness --provider claude-code-opus`). Claude reaches the
  toolbox through the MCP relay **fx-nanomcp** (`fx-nanomcp`), its own repo too.

The shared crates, `microprotocol` (the wire shapes, the policy, the session log) and `microprotocol-testkit` (test support), live in their own repo too: **fx-microprotocol**, checked out in `fx-agents/`; this workspace path-depends on `../fx-microprotocol/crates/`, so it does not build without that checkout.

The toolbox and the session proxy live in their own repos too, beside this one in `fx-agents/`:

- **fx-microtoolbox** (`fx-microtoolbox`): the tools, one-shot or long-lived (`--serve`, MCP for the cores), and the sandbox authority that compiles the rules into a seatbelt profile and spawns every tool inside it; its own [technical design](../fx-microtoolbox/docs/technical-design.md) covers it. The harness only spawns it and talks to it.

- **fx-microproxy** (`fx-microproxy`): the only network way out of the
  sandbox, one per session; the harness speaks `microprotocol::proxy_wire`
  to it ([core-design.md](docs/core-design.md#the-session-proxy)).

Behaviour, configuration and the sandbox design are documented in this
repository's `docs/`: [functional-design.md](docs/functional-design.md) and
[technical-design.md](docs/technical-design.md) (short overviews, each linking the
designs by topic), [features.md](docs/features.md),
every config key with its default in the config reference (microskills' `config-reference.md`, made by `fx-microharness --reference --defaults microspace.toml`),
and the JSONL wire in [protocol.md](docs/protocol.md).


## Install

On macOS (the sandbox is seatbelt, so macOS is the only platform where sandboxed
tool calls run).

Releases install from their GitHub release's published assets, with `fx-agents-install` (inside a MICA session, the `install-release` tool): what is installed is exactly what was published. Each release's assets are a tarball of the binaries (the shipped defaults, `microspace.toml`, and the system prompt, `SYSTEM-PROMPT.md`, come from microskills: its installer links them into `~/.config/fx-agents/`), `fx-microharness-<version>-aarch64-apple-darwin.tar.gz`, and its `SHA256SUMS`.

**Config comes in four tiers** ([config-design.md](docs/config-design.md#config-in-four-tiers)): the shipped defaults (never edited), your own `~/.config/fx-agents/microspace.local.toml`, then a microspace's `.microspace/config.toml` and `config.local.toml`, each starting with `format = "fx-microspace-config"` and `version = 2`.

**Model tiers** ([docs/model-tiers.md](docs/model-tiers.md)): a tier (`large`, `medium`, `small`: Opus, Sonnet, Haiku) names how capable a model an agent needs, and each provider maps the tiers to its own models; `/tier` pins one, and `fx-microharness --set-default-provider NAME` moves every agent that follows the config to another provider at its next turn.

**An agent's home** ([docs/agent-home.md](docs/agent-home.md)): the directory its turns end in and a start or resume begins in: the folder of its package (`<name>.agent/`), where `--home DIR` or `start-agent`'s `home` make a new agent's; the harness takes the agent home as every turn ends (`[harness] return-home`), and `$MICA_HOME` holds it.

**A new release reads only its own data format** (no migration): `fx-microharness --check-data` lists every file it cannot read, as JSON lines `{"path", "reason"}` (exit 0 when all is current, 1 when it listed any, 2 when the check failed), and a session refuses to start on any. `fx-agents-install` runs the check, archives what it lists to `~/.local/state/fx-agents/archive/`, then installs; `microscope --safe-mode` reports the findings instead of refusing. Only the user level and the current microspace (or `--microspace PATH`) are checked: other microspaces are not yet.

A development build, from this checkout, installs with:

run the shared global `install-binaries` reported script (inside a MICA session, the `install-binaries` tool; its facts for this repo are in `.microspace/install-binaries.toml`).

It is for development builds only, never for releases: it runs `cargo install --locked --force --path crates/microharness`, installing this repo's binaries only (`fx-microharness`, `mica`, `fx-microagent`, `microagent`). Each sibling repo installs its own binaries with its own `install-binaries`: fx-microtoolbox, fx-microproxy, fx-microloop, fx-microclaude and fx-nanomcp. A full install runs each of them; install the toolbox and the relay no later than the harness.

They must all sit in the same directory: the harness runs the cores, the
toolbox and the proxy from beside its own binary, never from `PATH` or the
current directory.
Curated `.py` scripts need a Python: the shipped defaults set `python-path` to
uv's stable link `~/.local/bin/python3.14` (`uv python install 3.14`). When it doesn't exist, or
`python-path` is empty or unset, MICA still starts: the built-in tools work,
curated `.py` scripts fail, and one startup notice says why. It never
searches `PATH` for one. To use another, set `python-path` under `[toolbox]` in
`~/.config/fx-agents/microspace.local.toml` (e.g. to the output of `uv python find --managed-python`).
On a Mac, avoid `/usr/bin/python3`: it is a launcher stub into Xcode, and the
sandbox blocks it.


## Troubleshooting

**A broken config:** a launch that refuses on the config names the file, the line and what was expected, and ends with how to start anyway:

- `mica --safe-mode` (or `fx-microscope --safe-mode`) starts with the broken parts left out and lists each one at the top of the session, so MICA can help fix them
- the sandbox never loosens: a broken `[toolbox]` means the shipped defaults' rules, under which the config files are read-only to the tools (each fix is an unsandboxed edit you approve)
- with no provider that works: `mica --safe-mode --provider-url URL --model MODEL` for an OpenAI-compatible endpoint (a key, if it needs one, in `credentials.toml`'s `[safe-mode] api-key`, or in `MICA_SAFE_MODE_API_KEY` when that file is what broke); without it, safe mode falls back on the claude core if it is installed
- `fx-microharness --check` validates the fixed config before a normal start

**Several Claude Code accounts** ([context-and-usage-design.md](docs/context-and-usage-design.md#claude-accounts)): `fx-microharness --add-claude-account NAME` signs in to another account, `--claude-account NAME` makes it the active one (every agent follows at its next turn), `--claude-accounts [--json]` lists them and `--remove-claude-account NAME` forgets one; `--usage` shows the other accounts' last figures too.

**No API key for the chosen provider** (the default, `claude-code-sonnet`, runs on the Claude subscription and needs none; a Fireworks or Anthropic provider does): the session starts anyway, and says which key is missing; a message fails with the same notice until you add the key or switch with `/provider` (`/provider claude-code-sonnet` for the subscription).

**An update broke MICS:** keep an emergency copy of a working one. After checking a release, run `fx-microharness --save-emergency`: it copies the four programs, the shipped config and one Anthropic API provider (with its key) into `~/.local/state/fx-agents/emergency/` and writes `~/.local/bin/mics-emergency`. Then `mics-emergency` starts it in the current folder, `mics-emergency --prev` starts the copy before, and `mics-emergency --check` prints versions and loads the config without calling a model. More in the functional design's [Emergency MICS](docs/functional-design.md#emergency-mics).

More in the configuration design's [A broken config, and safe mode](docs/config-design.md#a-broken-config-and-safe-mode).


## Layout

| Crate               | Binary                                                      | Holds                                                 |
| ------------------- | ----------------------------------------------------------- | ----------------------------------------------------- |
| `microharness-core` | (library, the harness)                                      | the REPL, gates, conversations, config, the core link |
| `microharness`      | `fx-microharness` (+ `mica`, `fx-microagent`, `microagent`) | the launch wiring and the binary-level tests          |

`microprotocol` (the shared leaf) and `microprotocol-testkit` (test support) come from `../fx-microprotocol` by path, as they do for fx-microloop, fx-microclaude, fx-microtoolbox and fx-microproxy: each builds into its own repo's `tmp/target/`. fx-microharness
finds its cores, its toolbox and its proxy beside itself, so they meet once installed --- each repo's `install-binaries`
puts its binaries in `~/.cargo/bin`. A dev build in `tmp/target/debug/` finds no
cores of its own: to try a core change end to end, install it with that repo's
`install-binaries` script and run the installed `fx-microharness`.

The terminal UI is fx-microscope (MICS), its own repository — it depends
on `microprotocol` alone and links nothing in this workspace.

The processes are peers that share only one leaf crate: each binary crate
depends only on `microprotocol` (from fx-microprotocol).

The terminal UI is a client of the JSONL protocol ([docs/protocol.md](docs/protocol.md)),
as Macroscope is: the agent core emits every event and gate as a JSON line, and
in a drawing session the binary (`microharness`) becomes the UI's launcher ---
the TUI runs as the parent process, the core as its child on the wire, and the
launcher draws the child's lines and answers its gates; without it the same
lines go to stdout. The core and
the TUI each depend only on `microprotocol`, so the wire is the only way
between them --- `microharness` links both and never imports either's code.

Inside `microharness-core/src/`, the modules are grouped by concern:

| Module         | Holds                                                                                                                          |
| -------------- | ------------------------------------------------------------------------------------------------------------------------------ |
| `config`       | the frozen config core, its `tiers`, one submodule per table (`inference`, `conversation`, `toolbox`), `warnings`, `safe_mode` |
| `conversation` | the conversation on disk and its lock, `names`, the provider pin (`providers`), `system_prompt`, `rules`                       |
| `cores`        | the conversation's core: `link` (spawn, configure, turns, serving the toolbox's calls) and `toolhost` (the long-lived toolbox) |
| `tools`        | tool banners, gates and dispatch to the toolbox; `dispatch`, `netproxy` (the session proxy and its console)                    |
| `ui`           | the front-end seam (`events`, `jsonl`, `jsonl_mode`), what a gate's answer means (`gates`), `slash_commands`, `shell_escape`   |
| top level      | `entry`, `startup`, `init`, `exe`, `anonymous` (a plain folder's session: its dotdir in the state dir)                         |

Each module's tests sit beside it, as `<module>/tests.rs` or an inline `tests` module.


## Develop

The build goes to `tmp/target/` (`target-dir` in `.cargo/config.toml`): `tmp/`
always exists and the sandbox can write it, so there is no top-level `target/`.
For the same reason `xcrun`'s lookup cache goes in `tmp/xcrun_db` (`[env] xcrun_db`
in `.cargo/config.toml`): rustc and the `/usr/bin/cc` shim look their tools up
through `xcrun`, whose default cache in `/var/folders/` the sandbox denies.
`tmp/` is not tracked (it is in `.gitignore`): run `mkdir -p tmp` once after a fresh clone.
CI runs both test partitions on GitHub: see `docs/testing.md`, "Tests on GitHub". The license is MIT (`LICENSE`).

The binary-level tests run `tmp/target/debug/fx-microharness` against the scripted fake
model, so they need a current `fx-microloop`, `fx-microtoolbox` and `fx-microproxy` beside it: build them here first (the
`release-gate` and `regen-goldens` scripts do this themselves).

```sh
cargo build --manifest-path ../fx-microloop/Cargo.toml --target-dir tmp/target      # the micro core, for the binary-level tests
cargo build --manifest-path ../fx-microtoolbox/Cargo.toml --target-dir tmp/target   # the toolbox, likewise
cargo build --manifest-path ../fx-microproxy/Cargo.toml --target-dir tmp/target     # the session proxy, likewise
cargo nextest run --workspace                      # or cargo test; unit tests, binary-level tests and goldens
cargo clippy --workspace --all-targets
cargo llvm-cov nextest --workspace --profile ci --summary-only --fail-under-lines 95   # the full release gate: whole suite + 95% coverage floor in one run (the end-of-day regression run only)
cargo check --target aarch64-apple-darwin          # from Linux: the macOS build compiles
```


## Release

Bump `version` under `[workspace.package]` in `Cargo.toml` (then `cargo build --workspace`
so `Cargo.lock` picks it up, `UPDATE_GOLDEN=1 cargo test -p microharness --test scenarios`
for the version golden, and `UPDATE_GOLDEN=1 cargo nextest run -p microharness --test
jsonl_mode the_recorded_session_fixture_is_what_serve_sends` for the recorded JSONL
session), in a commit whose subject starts with the version (`1.42.0: what it is`). Tag
the merge commit locally --- `git tag -a v<version>`, its message the commit subject ---
and push the branch and the tag together. 
Then publish the built binaries on the tag's GitHub release: `cargo build --release -p microharness`, tar `fx-microharness`, `mica`, `fx-microagent` and `microagent` from `tmp/target/release/` into `tmp/release/<version>/fx-microharness-<version>-aarch64-apple-darwin.tar.gz` with `COPYFILE_DISABLE=1 tar --no-mac-metadata` (so no AppleDouble `._*` files go in; check with `tar -tzf`), and run the `publish-release` safe script on that directory (it writes `SHA256SUMS` and creates or updates the release).
Last, install the published release with the `install-release` safe script (its `version` the one just published): it waits for that release to be the latest, then installs its assets with `fx-agents-install`. Never install a release with `install-binaries`; it is for development builds.
Reported scripts (on the host, no prompt, each run recorded) wrap the test steps: `regen-goldens` is the dotdir's own, and `release-gate` is the shared global reported script, configured for this repo by `.microspace/release-gate.toml`. Both return a short summary and keep
their full output in `tmp/release-gate.log` and `tmp/regen-goldens.log`.

`release-gate` has two modes. `quick` (the default, for a daytime release) runs plain nextest, with no coverage, on only the workspace packages with files changed since the last `v*` tag, and the packages that depend on them (transitively, dev-dependencies included; a change to the root `Cargo.toml` or `Cargo.lock` beyond version lines counts as every package; if `cargo metadata` fails, the whole workspace runs, and the verdict says why); its `filter` argument (a nextest filter expression) narrows that to targeted tests, and with no changed package and no filter it runs no tests and says so. `full` is the whole suite under coverage with the 95% floor, and runs only in the end-of-day regression run. Both name the mode and what was tested.

