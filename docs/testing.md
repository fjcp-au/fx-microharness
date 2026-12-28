# Where the tests run


## Two sets

the user's rule (2026-11-24): get the most tested inside the sandbox, and let a test run outside it only when it cannot run inside with any reasonable effort; every run outside the sandbox needs his approval, and a pty test always runs outside it.

- **The inside suite:** everything the sandbox lets run. No localhost bind, no pty, no nested `sandbox-exec`, no read of `~/.cargo/bin`. It runs with no prompt: `release-gate` (quick mode) runs it on the nextest profile `inside`, and so does `cargo nextest run --workspace --features microharness-core/unix-endpoint --profile inside` by hand
- **The outside suite:** what must run outside the sandbox. It runs on the nextest profile `outside` through `release-gate` with `unsandboxed: true`, with the user's y/N, and only when a release needs it or for the end-of-day run; never an outside run an agent starts on the spot
- **Which test is in which:** `.config/nextest.toml` holds one filter, the outside list, written out in both profiles (the `outside` profile runs it, the `inside` profile runs its complement). A test the filter does not name runs inside the sandbox, so a new test starts there and fails there if it needs to run outside, until it is named in the filter (in both profiles). The tests are named in the filter one by one, so a test needs no `outside_` prefix (the suite's convention, misk's `docs/sandbox-split.md`, for a test that selects itself by name) to be selected; `outside_the_claude_transcripts_stay_unreadable_with_the_shipped_defaults` is named in the filter like the rest. The release gate checks the partition itself: a test in neither profile fails the call, and one in both warns
- **`.microspace/release-gate.toml`** names the two profiles (`inside-profile`, `outside-profile`), and passes the cargo feature below to every test run (`quick-args`, `full-args`)
- **The goldens split the same way:** `regen-goldens` (`.microspace/unsafe-scripts/`) reads its two profiles from `.microspace/regen-goldens.toml` (`inside-profile`, `outside-profile`)
  - Plain, it runs inside the sandbox and rewrites the inside profile's goldens, with no prompt
  - Called with `unsandboxed: true`, it rewrites the outside profile's (`rule_on_demand`), with the user's y/N
  - With neither profile named, the plain call refuses and the unsandboxed call runs everything on `ci`
  - A call whose inputs match the last clean run (no golden rewritten) except version fields skips, building and running nothing
    - the record is `tmp/regen-goldens-clean.json`
    - `rerun` true forces a run, e.g. after a toolchain change
  - Run the plain call as the tool, not its command in a sandboxed `run-shell`: that shell's sandbox denies the tests their `.agent` packages, and the goldens would record the refusal
- **The goldens show MICA's version as `<VERSION>`:** `scenarios.rs` masks it before comparing, so a release that bumps it leaves every golden passing
  - `the_goldens_name_no_version` fails if a golden names the version
- **An outside scenario pins its log events:** its `events = &[...]` in `scenarios.rs` names the events it keeps, and the golden's `=== log-events` holds only those (173332)
  - why: the start-up events (`start-phase`, `toolbox-identity`, `start-cache`, the core's `request`/`response`) follow the core's and the toolbox's versions; an outside golden is rewritten only with the user's y/N, so it would drift between runs


## The model on a Unix socket

The harness reaches its provider over HTTP, so a test that runs a turn needs a server to talk to, and the sandbox denies a TCP bind. The tests serve their fake model on a Unix socket under `$TMPDIR`, which the sandbox allows.

- **The servers:** the testkit's `FakeModel` (`Env::new_unix`, `FakeModel::start_unix`) and `Scripted` in `cli_a.rs`. The provider's `api-url` is `http+unix://<percent-encoded socket path>/<request path>`
- **`common::env()`** (and `Env::new_tiered_unix` in `scenarios.rs`) makes such an `Env`; **`common::env_tcp()`** makes the plain TCP one, for a test that needs a TCP model, the session proxy or the cage: those run outside the sandbox
- **The micro core reaches the socket** through fx-microloop's cargo feature `microloop/unix-endpoint`, and the harness lets it through with its own, `microharness-core/unix-endpoint`. Both are off in every shipped build; only the tests switch them on. A socket URL is never reachable from anything a model says: it is a provider's `api-url`, which the user's config sets, and a build without the feature refuses it (`cores::cage::unix_command`). `main_a_provider_on_a_socket_is_reached_only_with_the_unix_endpoint_feature` in `cli_a.rs` checks both builds, but the gate runs only the build with the feature: its refusing half runs with a plain `cargo nextest run -p microharness --test cli_a -E 'test(=main_a_provider_on_a_socket_is_reached_only_with_the_unix_endpoint_feature)'`
- **What the feature changes in the harness:** for a provider on a socket the micro core runs uncaged and with no proxy variables (the cage allows no socket but the toolbox's, and a sandboxed run cannot start one), and with `MICA_TEST_NO_PROXY` set (`common::equip` does it for a socket `Env`) no session proxy is started or reported on (`tools::netproxy`), since a sandboxed run cannot bind its port and would say so. The provider's host rule is not derived for a socket URL: `provider_host_rule` refuses the scheme
- **So a test on `common::env()` does not run the cage or the proxy:** the tests of those take `env_tcp()` and run outside the sandbox. The scenario goldens (`tests/golden/`) are recorded in this flavour: no `[network: through the session proxy ...]` notice, no `proxy` ports in the hello, and the micro core's own status text (`500 Internal Server Error`)
- **The core the tests spawn** is `fx-microloop` built beside the harness's own binaries, which must be built with `--features microloop/unix-endpoint` (the gate's `build-first` entry and `regen-goldens` do it)


## Start checks (122615)

- **The question:** does a test start the shipped binary the way the hub (maha) does, against a current config, and see it through its first model call?
- **The answer:** yes, in two places
  - the scenarios (`scenarios.rs`, inside) start the real `fx-microharness` in a throwaway microspace, with a current config header (below), against a scripted model, and compare the whole run
  - `shipped_reads.rs` (outside) starts real sessions with the shipped defaults as tier 1, the real toolbox, the session proxy and the micro core, and runs a tool call each
- **The header:**
  - the user tier's `microspace.local.toml` takes it from `microprotocol_sandbox::config_tiers` (`MICROSPACE_FORMAT`, `CONFIG_VERSION`) in `common::equip` (`common/mod.rs:231-235`)
  - the microspace's `.microspace/config.toml` and the global `microspace.toml` come from the testkit's hand-written `CONFIG_HEADER` (`version = 2`, fx-microprotocol `microprotocol-testkit/src/lib.rs:442`)
  - the testkit's `every_config_file_the_env_writes_is_config_v2` (lib.rs:1722) checks those with `check_header`
  - both live in fx-microprotocol, so a pin move changes the fixture or fails that test
- **The launcher copied:** maha's `launch` (`macroharness-sessions/src/agent.rs:207`) runs `mica [--anonymous] [new-agent flags] -` in the microspace; the tests copy that start through the testkit's `Robot` and `Env`
  - maha always passes `-` last and the tests pass no argument; in a fresh microspace both start a new conversation (`conversation.rs:221-243`)
- **No new test was needed:** the existing ones cover it; a drift in the launcher is for the gate step of 122613


## What runs outside the sandbox, and why

All of the outside tests are in the `microharness` crate's integration binaries (`crates/microharness/tests/`); every test of the library crates runs inside the sandbox. The partition is `.config/nextest.toml`.

- **Tools that run under `sandbox-exec`:** a tool call the toolbox runs as a sandboxed script (`read-file`, `write-file`, a sandboxed `run-shell`) starts `sandbox-exec`, which cannot start inside the sandbox. `rule_on_demand` (scenarios), `main_tools_get_the_conversation_and_a_switch_moves_them` (cli_a), the tests of `jsonl_mode` that run a tool (a running command's output, a rename's effect on the next call, an agent's editor write, an urgent mail's notice), and the `test_sandboxed_*` and `test_session_proxy_enforces_...` tests of `tools.rs`, which run the toolbox under `sandbox-exec` themselves (they fail, not return, where it does not work: an outside test never skips quietly), and `outside_the_claude_transcripts_stay_unreadable_with_the_shipped_defaults` (`tools.rs`): the harness loads the shipped defaults as tier 1 and runs a `run-shell` that must read `~/.claude/settings.json` but not any `~/.claude*/projects/`
- **The shipped reads, tool by tool:** the whole `shipped_reads` binary (204752) starts real sessions with the shipped defaults as tier 1
  - one test per tool the shipped list must serve: `uv`, `cargo`, `swift`, `git`, `markdown-tools`, `read-binary`, `fetch-url`, `/bin/sh` with the machine's time zone, a script of each tier, and `--check`'s dead paths
  - and the refusals: the data volume's form of a denied user file, and `/private/etc/ssh/sshd_config`
  - tier 2 grants the real home's toolchains (`~/.cargo/`, `~/.rustup/`, `~/.local/`), as the user's own does; a missing tool or no network fails its test
  - tier 2 also grants the cargo config files above the test's microspace (it sits in this repo's `tmp/`), and, for the Swift row alone, the user's temp folders, as a Swift developer's own tier 2 would
  - its own slow-timeout in the `outside` profile: the rows build a crate and a Swift package from cold
- **The session proxy, the cage and a TCP model:** `the_hello_comes_first_and_startup_notices_are_events` (the hello's proxy ports), `main_says_nothing_about_a_working_network_proxy`, `startup_warnings_stay_silent_when_clean`, `main_a_provider_host_needs_no_toolbox_rule`, `main_a_harness_rule_denies_the_provider_host` and `main_the_gate_says_where_an_unsandboxed_calls_network_goes` (cli_a), and the tests of `cores.rs` that run a core through the proxy: the claude core and the micro core in its cage. A fake claude core still needs a proxy to start (`--proxy-port`), and the proxy listens on loopback TCP
- **The installed toolbox:** the `mcp_e2e` tests and the claude core's MCP tests in `cores.rs` copy `~/.cargo/bin/fx-microtoolbox` and run an MCP fixture server under it
- **A TCP server of the test's own:** `main_dispatches_fetch_url` fetches a page from the testkit's static server, which binds `127.0.0.1`; the tool's request is to a TCP URL
- **A pty:** `main_set_title_fast_exit` and `test_main_intercepts_a_leading_set_title` open one (`openpty`)
- **The real `sips`:** `resize_fits_the_long_side_with_the_real_sips` runs macOS's own image tool, which fails inside the sandbox
- **A real secrets folder:** `an_include_never_reads_a_secret_whatever_the_allows_say` (microharness-core's recipe tests) and `the_shipped_rules_and_the_init_template_keep_the_concept_s_domains`, `an_ok_allow_under_a_tail_is_hoisted_and_a_broad_one_leaves_the_denies_ahead_of_it_standing` and `a_deny_ahead_of_an_ok_at_a_secret_still_decides_after_the_hoist` (microharness-config's toolbox tests) each make a real secrets folder, which the shipped anywhere deny (`/**/.microspace/secrets/`, `/**/.macrospace/secrets/`) refuses inside
  - `$/tmp/` is not reopened for them with a `secret = "ok"` allow
- **Claude's sessions folder stays inside, by its name:** the shipped deny on Claude transcripts (`.claude*/projects` anywhere under `~/`) also refuses the `claude_account` tests' fake home under `$/tmp/`
  - so a unit-test build names the shared sessions folder `projects-test` (`claude_account::SESSIONS`), and those tests run inside the sandbox
  - the real name is one constant, `links::CLAUDE_SESSIONS`, which the toolbox's own links use too; their test checks it inside, since it never makes a `projects` folder
  - the deny is not reopened for `$/tmp/`
  - the real name is proved outside: `claude_account_paths` runs `--add-claude-account` and `--remove-claude-account` through the binary, with a fake `claude` on PATH, and checks the `projects` link and that the shared sessions stay
- **Skips elsewhere stay in the sandbox where they ran:** the process-signalling tests of `netproxy` and the git test of `pairing` run for real in the sandbox; the one that looks for a mounted external volume skips when none is attached, which is the hardware's doing

What would move more of them into the sandbox: a fake claude core that starts with no proxy (a test seam like the micro core's), the session proxy listening on a Unix socket (fx-microproxy), and the MCP tests using the toolbox built beside the tests instead of the installed one, once the MCP servers it hosts can run without `sandbox-exec`.


## The built-in rules and the tests that make packages

- **The sandbox's built-in rules** ([sandbox-design.md](sandbox-design.md)) refuse a sandboxed process any write at or inside a `*.agent` folder, in any folder and any case; a sandboxed test run is no exception
- **So the tests make their packages with the test suffix:** `.cargo/config.toml` sets `MICA_TEST_PACKAGE_SUFFIX = ".agent-test"`, and a debug build's `locations::package_suffix()` (mitp 7.0.0) reads it, so the store finds `*.agent-test` packages and the rules leave them alone
- **A test names a package through the suffix, never a literal `.agent`:** `package_suffix()`, or the helpers `t(...)` (`tests/common`, the store's tests) that turn a written `x.agent` into `x.agent-test`; a golden maps the suffix back to `.agent`
- **A release build ignores the variable:** its suffix is always `.agent`
- **The Bin:** a sandboxed process can't write the Finder's Bin, so the tests set `MICA_TEST_BIN` (`common::isolate`, the config's `test_env`) to a folder under the test's root, and a delete moves the package there
- **A release build honours `MICA_TEST_BIN` too:** harmless, since only whoever launches the process can set it
- **The old store** (`.microspace/agents/`) is refused for the chain's own microspace only, so a temp microspace's old store is still written by the tests


## Checks for an outside run

The built-in rules and the shipped denies are tested against the chain as written; these need the real kernel, through a real chain, so they are checked by hand on an outside run:

- **No writes through hard links out of a package:** a hard link inside a `*.agent` folder to a file outside it cannot be written
- **`~/.claude*/projects/` is unreadable** through a real chain: `~/.claude/projects/` and a `~/.claude-NAME/projects/`, a link or a real folder
- **Reads beside another package:** a sandboxed command still reads another package's `agent.json` and its files, and writes none of its `conversation/`


## Checking the partition

- `cargo nextest list --workspace --profile inside` and `... --profile outside` together list every test of `cargo nextest list --workspace`, and share none
- The test counts are not written here; the lists are the record


## Tests on GitHub

- **The workflow** `.github/workflows/ci.yml` runs both partitions on a macOS runner, `inside` then `outside`, started by hand from the Actions tab
- **The siblings** the outside tests need (microloop, microproxy, microtoolbox) are checked out beside the harness and built first, as `.microspace/release-gate.toml` does locally
- **The MCP end-to-end tests** need `mcp-fixture-server` and an installed toolbox; the workflow builds both, and with `CI` set a test that would skip fails instead
- **The `filter` input:** an optional nextest filter expression, passed as `-E` to both steps for a limited rerun; empty runs every test, and a filter that matches nothing in one partition passes it
- **Xcode.app:** the runner's `/Applications/Xcode.app` is a link, so the workflow first swaps in the real folder; the planted-link guard (`docs/sandbox-design.md`) then stays quiet
- **markdown-tools:** the workflow installs it with `uv tool install` from its public repo, for the shipped_reads test
- **The local gate** `.microspace/release-gate.toml` stays as it is
