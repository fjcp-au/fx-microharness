# Microspace-level instructions for AI agents

The AI agent harness developed in this microspace is 'fx-microharness'.

fx-microharness is ALSO the agent harness used to do work in this microspace.

Keep the two uses clear, because it is potentially confusing: this repo *is* the harness, and it is also *built with* the harness (the installed `fx-microharness` tool from your last release).



## The release gate

- The `release-gate` script is the shared global unsafe script, configured for this repo by `.microspace/release-gate.toml`; it has two modes: `quick` (the default) and `full`
- **The tests are sorted into the inside suite (inside the sandbox) and the outside suite (outside it)** (`docs/testing.md`; the filter is in `.config/nextest.toml`, nextest profiles `inside` and `outside`): run `release-gate` (inside the sandbox, no prompt) before a release, and `release-gate` with `unsandboxed: true` (the outside suite, with the user's y/N) only when a release needs it and for the end-of-day full run; never an outside run on the spot
- A new test runs inside the sandbox unless it is named in the outside list in `.config/nextest.toml` (both profiles); a test that needs a localhost bind, a pty, a nested sandbox or the installed toolbox goes in that list, with its reason in `docs/testing.md`
- A daytime release uses `quick`: plain nextest (no coverage) on only the packages with files changed since the last `v*` tag and the packages that depend on them (transitively, dev-dependencies included), narrowed further by `filter` (a nextest filter expression) for targeted tests; a change to the root `Cargo.toml` or `Cargo.lock` beyond version lines counts as every package, as does a failed `cargo metadata` (the dependents are then unknown)
- `full` (the whole suite under coverage, with the 95% floor) runs only in the end-of-day regression run, when arch sends it, and only through `release-gate` with `unsandboxed: true`, which runs both profiles under the one floor (the plain call covers the inside suite alone and has no floor); never run it otherwise


## Releasing

This repo's facts for the shared `ship` and `get-latest` skills.

- **The version:** `[workspace.package] version` in the root `Cargo.toml`; every crate inherits it
- **Commit with `paths`, never `all`:** `all` would sweep in the untracked `*.agent/` folders and `z_archive/`
- **The test feature:** the inside tests need `--features microharness-core/unix-endpoint` (their model is on a Unix socket); `release-gate` passes it
- **The release build never takes that feature:** `cargo build --release -p microharness`, into `tmp/target/`
- **Checks of its own:**
  - after the bump, run `regen-goldens`; a rewritten golden should differ only in its version line
  - the feature-off test: `cargo nextest run -p microharness --test cli_a -E 'test(=main_a_provider_on_a_socket_is_reached_only_with_the_unix_endpoint_feature)'`, sandboxed, with no features
- **The prompt check** (114647): before the bump's commit, run `fx-microharness --prompt-change OLD`, where OLD is the last release's `prompt-hashes.txt` (its asset, from `fx-microharness --prompt-hashes`)
  - it prints whether the frozen system prompt (`SYSTEM-FROZEN.md`) and the core tool list changed (a change to the shipped `SYSTEM-PROMPT.md` alone keeps the cache); a change sends every warm agent cold, so say its cost (agents, tokens) in the report to arch
  - pack this release's `prompt-hashes.txt` with the other files (the first release with it has no OLD)
- **The files to pack** from `tmp/target/release/`:
  - the binaries `fx-microharness`, `mica`, `fx-microagent` and `microagent`
  - `microspace.toml`, from `mica --print-defaults`, and `SYSTEM-PROMPT.md`, from `mica --print-system-prompt`: the installer (fx-microskills 1.93.55) still requires both, until the installer half of 041502 lands; then drop them
  - `prompt-hashes.txt`, from `fx-microharness --prompt-hashes`, run on the packed binary
  - run those commands on the packed binaries (extract the tarball first), never on `tmp/target/release/`, which another build may have rebuilt
  - check that `mica --version` and each file's header line name the new version
- **Only the harness ships here:** the toolbox, the proxy, the cores and the relay ship from their own repos, on their own versions; `install-binaries` installs `fx-microharness` and its aliases only
- **Sibling checkouts:**
  - the workspace builds against `../fx-microprotocol/` by path; that repo versions it, and a release here doesn't move it
  - the outside tests run `tmp/target/debug/fx-microharness` beside a current core, toolbox and proxy: first `cargo build --manifest-path <repo>/Cargo.toml --target-dir tmp/target` for each of `../fx-microloop`, `../fx-microtoolbox` and `../fx-microproxy`
