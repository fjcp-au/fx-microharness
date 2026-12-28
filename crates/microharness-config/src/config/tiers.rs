//! The config's four tiers, as the harness loads them (fx-microprotocol's
//! `config_tiers` holds the files, the checks and the merge rules):
//!
//! | Tier | File                                     | Source label   |
//! | ---- | ---------------------------------------- | -------------- |
//! | 1    | `$(user-config)/microspace.toml`         | `global`       |
//! | 2    | `$(user-config)/microspace.local.toml`   | `global-local` |
//! | 3    | `$(microspace-config)/config.toml`       | `microspace`   |
//! | 4    | `$(microspace-config)/config.local.toml` | `local`        |
//!
//! Every file starts with `format = "fx-microspace-config"` and `version = 2`
//! (config v2); any other version refuses to start.
//!
//! Tier 1 is the release's shipped defaults: `assets/defaults/microspace.toml`,
//! installed with a header line carrying the release and the sha256 of the
//! rest. The binary embeds the same file, as the reference the startup check
//! compares against, the copy `--init user` writes, and the stand-in when the
//! disk file is missing or (in safe mode) broken; the config MICA *loads* is
//! the disk file whenever there is one.
//!
//! An anonymous session reads tiers 1 and 2 alone.

use std::path::{Path, PathBuf};
use std::sync::RwLock;

use microprotocol_sandbox::config_tiers::{self, DefaultsCheck, Tier, TierFile};
use serde_json::{Map, Value};

use crate::config::{self, safe_mode, Fallible, Fatal};

/// tier 1's body, as shipped (the header is the release's, added on install)
pub const DEFAULTS: &str = include_str!("../../assets/defaults/microspace.toml");

/// fx-microscope's table (its `log-level`): the harness accepts it and leaves it alone
pub const MICROSCOPE_TABLE: &str = "microscope";

/// the top-level tables a tier may hold: the harness's, fx-macromail's
/// `[mail]` and fx-microscope's `[microscope]`, which the harness leaves alone, `[level]`, the packages (`config::packages`),
/// and `[mcp]`, the MCP servers
/// (checked per file by `Tier::new`, read by `mcp_config::mcp_servers`)
pub const TABLES: [&str; 10] = ["toolbox", "inference", "agent", "usage", "tools", config_tiers::HARNESS_TABLE, config_tiers::MAIL_TABLE,
                               MICROSCOPE_TABLE, config_tiers::LEVEL_TABLE, microprotocol_sandbox::mcp_config::MCP_TABLE];

/// tier 1 as this release ships it: the header line, then the body
pub fn shipped_defaults() -> String {
    config_tiers::with_defaults_header(crate::VERSION, DEFAULTS)
}

/// a shipped TOML text as a JSON map (a shipped file that doesn't parse is a
/// build defect: the tests catch it)
pub fn parse_shipped(text: &str) -> Map<String, Value> {
    match text.parse::<toml::Table>() {
        Ok(t) => match config::toml_to_json(&toml::Value::Table(t)) {
            Value::Object(m) => m,
            _ => Map::new(),
        },
        Err(e) => panic!("a shipped config file is not valid TOML: {e}"),
    }
}

/// tier 1's body, parsed
pub fn defaults_table() -> Map<String, Value> {
    parse_shipped(DEFAULTS)
}

/// a JSON value as TOML (a null, which TOML lacks, as "")
pub fn json_to_toml(value: &Value) -> toml::Value {
    match value {
        Value::Null => toml::Value::String(String::new()),
        Value::Bool(b) => toml::Value::Boolean(*b),
        Value::Number(n) => n.as_i64().map_or_else(|| toml::Value::Float(n.as_f64().unwrap_or(0.0)), toml::Value::Integer),
        Value::String(s) => toml::Value::String(s.clone()),
        Value::Array(items) => toml::Value::Array(items.iter().map(json_to_toml).collect()),
        Value::Object(m) => toml::Value::Table(m.iter().map(|(k, v)| (k.clone(), json_to_toml(v))).collect()),
    }
}

/// the config reference (`--reference`): every key the shipped defaults set, with its
/// kind and its default, generated from tier 1's file so it can't drift
pub fn reference() -> String {
    reference_of(DEFAULTS, "miha's built-in copy of the shipped defaults")
}

/// `--reference --defaults FILE` (161401): the reference built from FILE, which must load as tier 1
/// (`check_defaults_file`), so its header can name fx-microskills' `microspace.toml`
pub fn reference_from_file(path: &Path) -> Result<String, String> {
    check_defaults_file(path)?;
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(reference_of(&text, "fx-microskills' `microspace.toml`"))
}

fn reference_of(defaults: &str, source: &str) -> String {
    fn walk(table: &Map<String, Value>, prefix: &str, rows: &mut Vec<[String; 3]>) {
        for (key, value) in table {
            if prefix.is_empty() && config_tiers::HEADER_KEYS.contains(&key.as_str()) {
                continue; // the header, not a setting
            }
            let dotted = if prefix.is_empty() { key.clone() } else { format!("{prefix}.{key}") };
            let (kind, default) = match value {
                Value::Object(inner) => {
                    walk(inner, &dotted, rows);
                    continue;
                }
                Value::Array(items) if items.iter().any(Value::is_object) => ("list of tables", "the shipped chain: see the file".into()),
                Value::Array(_) => ("list", format!("`{}`", json_to_toml(value))),
                Value::String(_) => ("string", format!("`{}`", json_to_toml(value))),
                Value::Bool(_) => ("boolean", format!("`{value}`")),
                Value::Number(n) if n.is_f64() => ("float", format!("`{value}`")),
                _ => ("integer", format!("`{value}`")),
            };
            rows.push([format!("`{dotted}`"), kind.into(), default.replace('|', "\\|")]);
        }
    }
    let mut rows = vec![["Key".to_string(), "Kind".into(), "Default".into()]];
    walk(&parse_shipped(defaults), "", &mut rows);
    let widths: Vec<usize> = (0..3).map(|c| rows.iter().map(|r| r[c].chars().count()).max().unwrap_or(0)).collect();
    let line = |cells: [&str; 3]| -> String {
        let padded: Vec<String> = cells.iter().zip(&widths).map(|(c, w)| format!("{c}{}", " ".repeat(w - c.chars().count()))).collect();
        format!("| {} |\n", padded.join(" | "))
    };
    let mut table = line([&rows[0][0], &rows[0][1], &rows[0][2]]);
    table.push_str(&format!("| {} |\n", widths.iter().map(|w| "-".repeat(*w)).collect::<Vec<_>>().join(" | ")));
    for row in &rows[1..] {
        table.push_str(&line([&row[0], &row[1], &row[2]]));
    }
    format!("# Config reference\n\n\
             Generated from the shipped defaults (tier 1: {source}, \
             installed as `$(user-config)/microspace.toml`) by `config::tiers::reference` (`fx-microharness --reference`); microskills' gate \
             regenerates this file with `--reference --defaults microspace.toml` each release of the defaults.\n\n\
             - Every key below is a shipped default; any tier may set it, \
             the most specific winning, except `toolbox.rules`, whose chains join, most specific first \
             (`$(macrospace)/fx-microharness/docs/config-tiers-design.md`); \
             `format` and `version` head every file and aren't settings\n\
             - Your own settings go in `$(user-config)/microspace.local.toml` (tier 2), never in tier 1\n\
             - `fx-microharness --print-defaults` prints the file itself (with the release's header line)\n\
             - Keys the defaults leave unset (`allowed-providers`, `python-path`, a provider's tuning keys, ...) are \
             described in `$(macrospace)/fx-microharness/docs/config-design.md`\n\n\n\
             ## The keys\n\n{table}{OPS_SECTION}{GATES_SECTION}{ROLE_SECTION}{CHROME_SECTION}{MCP_SECTION}{CREDENTIALS_SECTION}{rust}", rust = rust_section())
}

/// the rules `--init` offers a Rust project, shown from the same file it inserts, so the two can't differ
fn rust_section() -> String {
    format!("\n\n## Rust microspaces\n\n\
             `fx-microharness --init microspace` in a directory with a `Cargo.toml` at its root adds the block below to the end of \
             the new `.microspace/config.toml`'s `toolbox.rules`, commented out: uncomment what you use to let cargo build in the sandbox. \
             An existing config is never edited; copy the block in by hand.\n\n\
             - **Read-write:** `~/.cargo/registry/`, `~/.cargo/git/` and cargo's two cache files, never all of `~/.cargo/`: its `bin/` \
             holds the toolchain's programs, which the sandbox can run without being able to read or rewrite them\n\
             - **Read-only:** `~/.rustup/`, which rustup's proxies read to find the toolchain\n\
             - **Network:** the crates.io index and download hosts; none for github.com, so a git dependency is fetched outside the sandbox\n\
             - **The project:** `$/Cargo.toml`, `$/Cargo.lock` and `$/crates/` matter only where the microspace's own rules narrow `$/`\n\n\
             ```toml\n[toolbox]\nrules = [\n    # ... the template's own rules ...\n{}\n]\n```\n",
            crate::assets::MICROSPACE_CARGO_RULES.trim_end())
}

/// what the ops of a `toolbox.rules` rule are, the two since fx-microprotocol 6.2.0 in particular
const OPS_SECTION: &str = "\nThe ops of a `toolbox.rules` rule: `files-read`, `files-write`, `files-*`, `network`, `pty`, `unix-sockets` and `*` (the last covers the files and network ops only):\n\n\
    - `unix-sockets` takes a directory (`path = \"$/tmp/\"`: absolute, ending in `/`) and allows Unix sockets under it; the shipped chain allows `$/tmp/` and nothing else, and a rule earlier in the chain may `deny` it. A macOS socket path is limited to 104 bytes, and an agent's `$(tmp)/` is already about 90 of them, so name a socket there briefly\n\
    - `pty` takes no path and allows opening pseudo-terminals. The shipped chain denies it, as its first rule: an allowed one would let a command read and write every terminal of yours, and the sandbox cannot narrow it to a test's own, so a test that needs one is host-only. A rule of a higher tier still comes first: a repo that accepts that adds `{ action = \"allow\", op = \"pty\" }` to its own `config.toml`\n\
    - **`symlink` on a write allow, a read allow or a deny:** for a rule that allows a write (`files-write` or `files-*`), or a `unix-sockets` rule, of any tier, the default (`warn`) does not draw a warning: it leaves the rule out. A sandboxed command can write in `$/` and the paths allowed, so it could plant a link there to somewhere else, and the allow would follow it. At start the harness leaves out such a rule, with a warning saying so and how to restore it, when its path is a symlink, or lies under a link that a write allow lets a command swap: a link at the path itself, or at a directory above it that a write allow covers (`$/docs/` covers `$/docs/sub/`), below the root it is written from (`$/`, `$(microspace-config)/`, `~/`, `$(user-config)/`, ...). A link above that root (`/var` to `/private/var`), or at a directory no write allow covers (your own `~/Development` on another volume), is left alone, and so is a path under no such root (`${DARWIN_USER_TEMP_DIR}/`: walked from `/`); a write allow that stays draws no startup symlink warning for such a link. A link made on purpose at the path itself (`~/.config/fx-agents/AGENTS.md` into a checkout) is kept when you declare its target: a write allow of your own in `microspace.local.toml` for exactly the link's real path, which grants the write (the warning at start names the path). A read allow is judged the same way (a link at its path, or under one a write allow lets a command swap, leaves it out) unless the link at its path is declared under `[toolbox.links]` (below). `symlink = \"ok\"` is retired: it has no effect, and start-up says so, with the `[toolbox.links]` entry to add instead. A rule with `symlink = \"critical\"` is not touched. A deny whose path is a link, or lies under a link a write allow lets a command swap, denies both the link's own place and its target, and says so at start\n\
    - **`[toolbox.links]`, the links you made on purpose:** the harness's own code, which runs outside the sandbox, follows no symbolic link except a system one (owned by root, in a folder only root can write), a link on the way to a folder it starts from, and the links declared here. The table counts in your own `microspace.local.toml` alone, which no sandboxed command can write; in any other file it is said and ignored. Each entry is keyed by the link's absolute path (`~/` allowed) and names its target, with a trailing `/` for a folder: `\"~/.config/fx-agents/rules\" = { target = \"~/Development/fx-agents/fx-microskills/rules/\" }`. An entry whose target is the other kind (a folder without the `/`, or no folder with it) is said and ignored. An entry declares the link only while the link on disk leads to that target. An undeclared link is skipped, with a warning naming the line to add; at a file a start needs (your `AGENTS.md`, `rules/`, `skills/` and script folders, the macrospace's `config.toml` and `AGENTS.md`) it refuses the start. `--check` lists the line to add for each undeclared link it met, and, under `Unused links:`, each of your target-form entries whose link no longer leads to its target (a checkout's lines once the installer has relinked the user config into its release): such an entry declares nothing, and you may delete it. An entry may name no target: `\"PATH\" = {}` (or `{ secret = \"ok\" }`) declares the link by its path alone, wherever it leads, with a trailing `/` on a folder's path, checked against where the link leads now. Its path may use only roots that expand the same everywhere (`~/`, `$(user)/` and the other user roots, or an absolute path); one with `$/`, `$(tmp)/`, a macrospace, microspace or agent root, or `${NAME}` is said and ignored. Such an entry is followed only when both hold: the toolbox lists `path-only-links` and `self-loaded-links`, so that it fences the link; and FXMacroscope's fenced set names it in `fenced_links`, which it does once every process that could re-point the link fences it. FXMacroscope hands the set over at launch, read before the config is loaded, and each later `harness` line replaces it. Only then is it passed in `--links`, judged per call. Until then the harness and the toolbox refuse the link, and start-up says why; at a file a start needs, the start goes on without it, with a notice. A MICA run without FXMacroscope never follows one; it writes a record of the entries its own processes fence under `$(user-state)/macroharness/fenced/`, so the harnesses count them. A path-only entry that a write allow could cover is warned of at start, naming the rule and the target-form line to use instead: once the link is fenced, a write that replaces it fails. A declared link that leads into a path the shipped file denies as a secret (`~/.ssh/`, `~/.config/gh/`, `~/Library/Keychains/`, `$(user-config)/secrets/`) refuses the start, unless its entry says `secret = \"ok\"`; that admits tool reads of the secret, and never an include of it into the prompt. The toolbox is passed the declared links (`--links`) only when it lists the `declared-links` feature. The installer's own links need no line: each user config entry it links into `~/.local/share/fx-microskills/current/` (`AGENTS.md`, `rules/`, `skills/` and the script folders), and `current` itself, which may lead to any folder directly inside `~/.local/share/fx-microskills/`, as each install moves it. A harness started from last known good (an executable in `~/.local/share/fx-agents/last-known-good/bin/`) reads those entries through `~/.local/share/fx-microskills/last-known-good/` instead of `current`, and the macrospace's `AGENTS.md`, `roles/` and `rules/`, where they link into wow's release, from its own `wow/` folder. No link is re-pointed. An executable anywhere else behaves as production does. A write allow that could cover `~/.local/share/fx-agents/` is named at start. A toolbox that does not list `within-links` (before fx-microtoolbox 1.143.0) is not passed `current`, so its tools refuse that link, and start-up says so. A write allow that could cover `~/.local/share/fx-microskills/` is named at start: a warning with a toolbox that lists `within-links`; with an older one, the harness stops following `current` too, so the skills, rules and config it leads to are not loaded until the toolbox is updated or the rule narrowed. Wow's `current`, in `~/.local/share/fx-agents/wow/`, is declared the same way (`within`) and judged on its own, apart from the other `current` links. It counts as fenced only with a toolbox that lists `installer-links-fenced` as well. A toolbox with `within-links` and without it follows wow's `current` unfenced, and start-up says so. A write allow over wow's folder is warned of with a toolbox that lists `installer-links-fenced`. With one that does not, the harness also stops following wow's `current` alone\n\
    - **Links in the prompt's own files:** a sandboxed command can write `AGENTS.md`, `rules/` and `skills/` of `$(microspace-config)/` and `$/`, so a link planted there would put a file the sandbox denies into the system prompt. Each prompt file, and each `rules/` and `skills/` folder, is opened one name at a time from a root agents cannot write, following only the links above. A secrets folder under any `.microspace/` or `.macrospace/` is denied by the shipped file as well (`/**/.microspace/secrets/`, a deny-only pattern path: no `missing` or `symlink` key)\n\
    - No rule opens a TCP listener or allows a sandbox inside the sandbox; such a test runs on the host\n";

/// the `[tools] ask` and `allow` lists, which the defaults leave unset (each command keeps its gate in code)
const GATES_SECTION: &str = "\n\n## Slash command gates\n\n\
    `[tools] ask` and `[tools] allow` say which slash commands an agent's call to the command's tool waits for your y/N, and which run at once; the defaults leave them unset. Details in `$(macrospace)/fx-microharness/docs/config-design.md#slash-command-gates`.\n\n\
    - **The keys:** lists of slash command names, as their tools are named (`provider`, `context-clear`); no globs. `ask = [\"tier\"]` makes `tier` ask; `allow = [\"provider\"]` lets `provider` run at once\n\
    - **Where they count:** only in your own `microspace.local.toml` and the macrospace's (`$(macrospace-config)/microspace.local.toml`), which no command may write. In any other file, or in one of those two that is a link, they are ignored, with a warning naming the file. The two files' lists merge by name\n\
    - **A mistake never refuses the start:** a name in both lists (or `ask` in one file and `allow` in the other) asks; a value that isn't a list of names leaves that file's lists out; an unknown name has no effect. Each draws a warning at start and in `--check`\n\
    - **A command in no list** keeps its gate in code: `/provider`, `/claude-account` and `/emergency-on` ask; `/tier` and `/model` run at once\n\
    - **`send-command`** has no entry of its own: a send asks when the command it sends does\n\
    - **A change applies at each agent's next start**\n";

/// a role's own `config.toml`, outside the tiers (135630)
const ROLE_SECTION: &str = "\n\n## A role's config\n\n\
    A role's `config.toml` (`roles/<role>/` or `roles.local/<role>/` in any level's config folder) has two keys (`$(macrospace)/fx-microharness/docs/roles.md`):\n\n\
    - `[inference] tier` (string): the agent's tier when it pins none; the narrowest level's wins\n\
    - `[tools] always` (list of tool names): loaded in full, added to the config's own list; every level's lists add up\n";

/// the `[toolbox.chrome]` keys, of which the defaults set only `enabled`
const CHROME_SECTION: &str = "\n\n## Chrome driving\n\n\
    `[toolbox.chrome]` is typed and checked when each config file loads (a bad file fails there, naming the file); behaviour in `$(macrospace)/fx-microharness/docs/functional-design.md#tools-the-model-has`.\n\n\
    - `enabled` (boolean, set to true by the shipped defaults, off where no tier sets it; the most specific tier that sets it wins): the `chrome-…` tools are offered and callable only where it is true; in safe mode (a tier left out) they are off\n\
    - `allow` (list of hosts) and `deny` (list of hosts, each optionally `host/path-prefix`): the union across tiers; the toolbox applies them (a denied host is refused). `allow` never skips the harness's prompt: every call asks\n\
    - An entry is the bare ASCII host (it covers the host and its subdomains), with no scheme, port, `user@`, `?` or `#`; a bad entry fails the load\n";

/// `credentials.toml`: where the API keys live, its tables, and what a broken
/// file or a missing key does (placeholders only: never a real key)
const CREDENTIALS_SECTION: &str = "\n\n## The credentials file\n\n\
    `credentials.toml` holds every API key the harness uses, and nothing else: no config file may hold one.\n\n\
    - **Where:** `$(user-config)/secrets/credentials.toml` (usually `~/.config/fx-agents/secrets/credentials.toml`). \
    The sandbox denies `$(user-config)/secrets/` to every tool and command\n\
    - **Format:** TOML. Each table holds one `api-key` string. An empty string, or a value such as `false`, counts as no key\n\
    - **Who edits it:** the user, by hand. An agent never reads, prints or writes it. \
    It tells the user which table and key to add, then checks with `fx-microharness --check`\n\n\
    The tables:\n\n\
    - **`[inference.providers.NAME]`:** the key for the provider table `NAME` of `[inference.providers]`. \
    The harness looks first under the name asked for (`--provider`, `/provider`), then under the provider it resolves to. A Claude Code provider needs none: it uses the Claude login\n\
    - **`[web-search]`:** the key for the shipped `web-search` tool, through its `injected:` source `credentials/web-search`\n\
    - **`[NAME]` for an MCP server:** `env-from` and `headers-from` name `credentials/NAME`, whose `api-key` is the value \
    ([MCP servers](#mcp-servers)). The server is left out while the key is missing\n\
    - **`[NAME]` for a curated script:** an `injected:` parameter with the source `credentials/NAME` gets its `api-key`. \
    The value goes on the script's stdin, never its command line. The call is refused while the key is missing\n\
    - **`[safe-mode]`:** the key for `--safe-mode --provider-url`. Without it, the environment variable `MICA_SAFE_MODE_API_KEY` is used\n\
    - **The emergency provider:** `fx-microharness --save-emergency` copies the `anthropic-opus` key (else the `anthropic` one), and nothing else, \
    into `$(user-state)/emergency/config/fx-agents/secrets/credentials.toml` (mode 600). Turning the emergency provider on copies nothing\n\n\
    Example, with placeholders:\n\n\
    ```toml\n\
    [inference.providers.NAME]\n\
    api-key = \"...\"\n\n\
    [web-search]\n\
    api-key = \"...\"\n\
    ```\n\n\
    When it goes wrong:\n\n\
    - **A broken file stops the start:** the error names the file, with the line and column, but never quotes the line, so no key is shown. \
    `fx-microharness --safe-mode` starts past it, with no keys from the file; `MICA_SAFE_MODE_API_KEY` still applies. A missing or unreadable file reads as empty\n\
    - **A missing key:** the session still starts, with a notice. Each turn on that provider fails until the key is added, \
    or `/provider` switches to another. `--check` lists it as a problem, not a failure\n\
    - **A key in a config file is refused:** an `api-key` in any tier's config file refuses that file, naming it and the key. \
    Keys live only in `credentials.toml`\n";

/// the `[mcp.servers.NAME]` keys, which the defaults set none of (a server is the user's own to
/// define), so the generated table can't show them
const MCP_SECTION: &str = "\n\n## MCP servers\n\n\
    `[mcp.servers.NAME]` defines a server the agent may use the tools of (behaviour: `$(macrospace)/fx-microharness/docs/functional-design.md#mcp-servers`; \
    the code: `$(macrospace)/fx-microharness/docs/technical-design.md#the-mcp-client`). The shipped defaults define none: add them to your own tier, \
    `$(user-config)/microspace.local.toml`. `NAME` is the prefix of the server's tools in the model's list (`NAME__tool`).\n\n\
    - **Where:** a server defined in the user's tiers (`$(user-config)/`) always counts. One defined in the macrospace's `microspace.toml` or in a \
    microspace's `config.toml` (or their `.local` files) counts only when a `.local` file OKs it: `[mcp] macrospace-servers = [\"NAME\"]` in the user's \
    `microspace.local.toml` for a macrospace's server, and `[mcp] microspace-servers = [{ name = \"NAME\", in = \"MICROSPACE\" }]` in the user's or the \
    macrospace's `microspace.local.toml` for a microspace's. Without the OK the start is refused, naming the file and the line to add (`--check` lists the \
    same). A name defined at two levels refuses the start. An OK'd server whose defining file a declared rule makes writable is refused too, naming the rule\n\
    - `enabled` (boolean, default `true`): `false` leaves the server out\n\
    - **A stdio server:** `command` (string, required), `args` (list of strings), `cwd` (string), `env` (table of strings; `${NAME}` and `$(name)` expand), \
    `env-from` (table of environment variable to credentials table)\n\
    - **An HTTP server:** `url` (string, required), `headers` (table of strings), `headers-from` (table of header name to credentials table)\n\
    - **OAuth, for an HTTP server:** `auth = \"oauth\"` (default `\"headers\"`), with an optional `oauth` table: `client-id`, `scopes` (list), \
    `callback-port` (1 to 65535), `metadata-url` (`https://`). FXMacroscope signs in and holds the tokens; MICA passes on only the header. \
    Read from the user's own files only, and never beside an `Authorization` header (fx-microprotocol's `docs/mcp-client.md`, \"OAuth\")\n\
    - **Secrets:** `env-from` and `headers-from` name a table of `credentials.toml` (`credentials/github`, whose `api-key` is the value); \
    a literal secret in `env` or `headers` is refused at load, and the server is left out when its credential is missing\n\
    - **For example:** `headers-from = { \"Api-Key\" = \"credentials/newrelic\" }` sends the `api-key` of `[newrelic]` in `credentials.toml` as the `Api-Key` header\n\
    - **A secret-looking name in `env` or `headers`** (`Api-Key`, `Authorization`, `NR_API_KEY`) loads only when its value is wholly `${NAME}`, \
    or a scheme (`Bearer `, `Basic `, `Token `, `Bot `, `ApiKey `, `Api-Key `) and then wholly `${NAME}`. \
    A literal around a reference (`sk-live-abc ${X}`, `${X}abc`) is refused\n\
    - `trust` (`\"sandbox\"` or `\"host\"`, default `\"sandbox\"`): a stdio server runs in the sandbox, with the rules of `toolbox.rules` and the server's own, \
    unless `\"host\"`, which runs it with no sandbox, with a warning at start. An HTTP server is reached through the session's proxy\n\
    - `approval` (`\"none\"` or `\"call\"`): whether each call asks y/N. The default is `\"none\"` for a stdio server in the sandbox and `\"call\"` for an HTTP or host-trust one\n\
    - `tools` (list of names or `*` globs): the tools to offer; unset offers all\n\
    - `always` (boolean, default `false`): keep this server's tools in the model's list in full; unset, they are deferred behind tool search (`[tools]` can still force a tool either way). The old `defer` key still loads and is ignored\n\
    - `[mcp.servers.NAME.toolbox] rules` (list of tables, as `toolbox.rules`): extra sandbox rules for this server's process only, such as a `files-read` rule \
    for where the program lives, a `files-write` rule for its cache, or a `network` rule for a host it fetches from\n\n\
    Example, a stdio server run with `uvx` (`pypi.org` and `files.pythonhosted.org` are in the shipped network rules; \
    the server's cache is its own to allow):\n\n\
    ```toml\n\
    [mcp.servers.time]\n\
    command = \"uvx\"\n\
    args    = [\"mcp-server-time\"]\n\n\
    [mcp.servers.time.toolbox]\n\
    rules = [{ action = \"allow\", op = \"files-write\", path = \"~/.cache/uv/\" }]\n\
    ```\n\n\
    Example, a stdio server run with `npx`. The shipped network rules deliberately leave out the npm registry, \
    so the server's own rules open it, and `~/.npm/` for npm's cache:\n\n\
    ```toml\n\
    [mcp.servers.memory]\n\
    command = \"npx\"\n\
    args    = [\"-y\", \"@modelcontextprotocol/server-memory\"]\n\n\
    [mcp.servers.memory.toolbox]\n\
    rules = [\n\
    \x20   { action = \"allow\", op = \"network\",     host = \"registry.npmjs.org\", port = \"https\" },\n\
    \x20   { action = \"allow\", op = \"files-write\", path = \"~/.npm/\" },\n\
    ]\n\
    ```\n";

/// what the startup check found tier 1 to be
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Defaults {
    /// an unedited shipped file of any release: microskills ships tier 1, so the binary's copy is not the reference (041502)
    Current,
    /// no file: the binary's copy stands in
    Missing,
    /// a header, and changes since
    Edited,
    /// no header: hand-written, or from before the tiers
    NoHeader,
    /// unreadable or broken, and safe mode put the binary's copy in its place
    Replaced,
}

/// tier 1's text on disk, checked against the binary's copy
pub fn check_defaults(text: Option<&str>) -> Defaults {
    let Some(text) = text else { return Defaults::Missing };
    match config_tiers::check_defaults(text) {
        DefaultsCheck::Unedited { .. } => Defaults::Current,
        DefaultsCheck::Edited { .. } => Defaults::Edited,
        DefaultsCheck::NoHeader => Defaults::NoHeader,
    }
}

/// `--check --defaults FILE` (041502): whether `path` would load as tier 1, through this binary's own loader: its header's hash
/// matches its body, it parses, and it passes the tier checks; the header's version on success
pub fn check_defaults_file(path: &Path) -> Result<String, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let version = match config_tiers::check_defaults(&text) {
        DefaultsCheck::Unedited { version, .. } => version,
        DefaultsCheck::Edited { .. } => return Err(format!("{}: its body differs from the hash in its header", path.display())),
        DefaultsCheck::NoHeader => return Err(format!("{}: it has no shipped-defaults header", path.display())),
    };
    let table = text.parse::<toml::Table>().map_err(|e| format!("{}: not valid TOML: {e}", path.display()))?;
    let Value::Object(map) = config::toml_to_json(&toml::Value::Table(table)) else { return Err(format!("{}: not a table", path.display())) };
    Tier::new(config_tiers::TIER_GLOBAL, path, map).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(version)
}

/// the startup warning for tier 1's state (None when it is current)
pub fn defaults_warning(state: &Defaults) -> Option<String> {
    defaults_warning_in(state, crate::install::root())
}

/// `defaults_warning` for a process that runs from `root` (last known good), or from production when none
pub fn defaults_warning_in(state: &Defaults, root: Option<&std::path::Path>) -> Option<String> {
    let file = config::global_config_file();
    let local = config_tiers::global_local_config_file();
    let file = file.display();
    let local = local.display();
    match state {
        Defaults::Current => None,
        Defaults::Missing => Some(format!("{file} is missing: this agent runs on the defaults built into fx-microharness --- {}", crate::install::reinstall_advice(root))),
        Defaults::Edited | Defaults::NoHeader => Some(format!(
            "{file} differs from the shipped defaults: move your changes into {local}, then {} to restore it", crate::install::reinstall_advice(root))),
        Defaults::Replaced => None, // safe mode's own announcement says so
    }
}

/// a rule's or env row's tier, in words, for a warning: None for tier 1,
/// whose rules and rows the warnings leave unmarked
pub fn tier_label(source: &str) -> Option<&'static str> {
    match source {
        config_tiers::TIER_GLOBAL => None,
        config_tiers::TIER_GLOBAL_LOCAL => Some("user local"),
        config_tiers::TIER_LOCAL => Some("microspace local"),
        config_tiers::TIER_MACROSPACE_MICROSPACE => Some("macrospace"),
        config_tiers::TIER_MACROSPACE_MICROSPACE_LOCAL => Some("macrospace local"),
        "anonymous" => Some("anonymous"),
        "fallback" => Some("fallback"),
        _ => Some("microspace"),
    }
}

/// the loaded tiers, most specific first: which file sets a key, for messages
static LOADED: RwLock<Vec<(PathBuf, Map<String, Value>)>> = RwLock::new(Vec::new());

/// the files read this session whose table is still named `[conversation]`, the old name of `[agent]`
static LEGACY_TABLE_FILES: RwLock<Vec<PathBuf>> = RwLock::new(Vec::new());

/// the old name of the `[agent]` table, still read
pub const LEGACY_AGENT_TABLE: &str = "conversation";

/// one line per file read this session that still names its `[agent]` table `[conversation]`: a note, not an error
pub fn legacy_table_notes() -> Vec<String> {
    let files = LEGACY_TABLE_FILES.read().expect("tiers lock");
    files.iter().map(|p| format!("note: {} names its table [conversation], now [agent]: it is still read, and [agent] wins when a file has both", p.display())).collect()
}

/// a tier's old `[conversation]` table moved into `[agent]` (the file's own `[agent]` keys win, at any depth);
/// true when there was one
fn normalise_agent_table(table: &mut Map<String, Value>) -> bool {
    fn merge(into: &mut Map<String, Value>, from: Map<String, Value>) {
        for (key, value) in from {
            match (into.get_mut(&key), value) {
                (Some(Value::Object(a)), Value::Object(b)) => merge(a, b),
                (Some(_), _) => {}
                (None, value) => {
                    into.insert(key, value);
                }
            }
        }
    }
    let Some(old) = table.remove(LEGACY_AGENT_TABLE) else { return false };
    let mut old = match old {
        Value::Object(m) => m,
        other => {
            // not a table: leave it for the table checks to name
            table.insert(LEGACY_AGENT_TABLE.into(), other);
            return false;
        }
    };
    match table.get_mut("agent").and_then(Value::as_object_mut) {
        Some(agent) => merge(agent, old),
        None => {
            let mut fresh = Map::new();
            fresh.append(&mut old);
            table.insert("agent".into(), Value::Object(fresh));
        }
    }
    true
}

/// the file that gives `keys` (a dotted path, e.g. ["agent",
/// "prompt"]) its value: the most specific tier that sets it, else the
/// nearest table on the path, else tier 1
pub fn file_of(keys: &[&str]) -> String {
    let loaded = LOADED.read().expect("tiers lock");
    for depth in (1..=keys.len()).rev() {
        let found = loaded.iter().find(|(_, table)| lookup(table, &keys[..depth]).is_some());
        if let Some((path, _)) = found {
            return path.display().to_string();
        }
    }
    config::global_config_file().display().to_string()
}

/// every loaded tier's own value of `keys`, most specific first, each with the file that holds it: for a key
/// where no tier overrides another (`[agent] place`: the narrowest value wins, whichever file sets it)
pub fn values_of(keys: &[&str]) -> Vec<(PathBuf, Value)> {
    let loaded = LOADED.read().expect("tiers lock");
    loaded.iter().filter_map(|(path, table)| lookup(table, keys).map(|value| (path.clone(), value.clone()))).collect()
}

fn lookup<'a>(table: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a Value> {
    let (first, rest) = keys.split_first()?;
    let value = table.get(*first)?;
    if rest.is_empty() {
        return Some(value);
    }
    lookup(value.as_object()?, rest)
}

/// the tier files, most specific first (where `diagnose::annotate` looks)
pub fn files_most_specific_first(tiers: &[Tier]) -> Vec<PathBuf> {
    tiers.iter().rev().map(|t| t.path.clone()).collect()
}

/// a tier's top level: the header's keys and the known tables (a typo'd
/// [toolbowx] must not sail through)
fn check_tables(tier: &Tier) -> Fallible<()> {
    let known = |k: &str| TABLES.contains(&k) || config_tiers::HEADER_KEYS.contains(&k);
    let mut unknown: Vec<&String> = tier.table.keys().filter(|k| !known(k)).collect();
    if unknown.is_empty() {
        return Ok(());
    }
    unknown.sort();
    Err(Fatal::Message(format!("error: {} may contain only format, version and the [toolbox], [inference], [agent], \
                                [usage], [tools], [harness], [mail], [microscope], [level] and [mcp] tables (found: {})",
                               tier.path.display(), config::diagnose::with_hints(&unknown, &TABLES))))
}

/// one tier's file loaded and checked
pub(super) fn load_one(file: &TierFile) -> Fallible<Tier> {
    let (tier, legacy) = read_one(file)?;
    if legacy {
        let mut files = LEGACY_TABLE_FILES.write().expect("tiers lock");
        if !files.contains(&tier.path) {
            files.push(tier.path.clone());
        }
    }
    Ok(tier)
}

/// one tier's file through the no-follow walk, parsed and checked as `config_tiers::load_tier` does: a missing or unreadable
/// file is an empty tier; an undeclared link refuses, naming the entry that would declare it
fn read_tier(file: &TierFile) -> Fallible<Tier> {
    use microharness_convos::confined;
    let bytes = match confined::read_file(&file.path) {
        Ok(bytes) => Some(bytes),
        Err(e) => match confined::link_refused(&e) {
            Some(link) => {
                let hint = if file.source == config_tiers::TIER_GLOBAL || file.source == config_tiers::TIER_GLOBAL_LOCAL {
                    // tiers 1 and 2 are read before the user's own table exists, so a line there cannot declare this link
                    let mut hint = "a line under [toolbox.links] cannot declare it, since this file is read first; replace the link with a plain copy of its target".to_string();
                    // only a file the installer links itself is declared when it is linked into the skills share
                    let installer_file = link.path == file.path && file.path.file_name().and_then(|n| n.to_str())
                        .is_some_and(|name| microprotocol_sandbox::links::INSTALLER_LINKS.iter().any(|&(n, _)| n == name));
                    if installer_file {
                        hint.push_str(&format!(", or link it into ~/{}/current/ as the installer does", microprotocol_sandbox::links::SKILLS_SHARE));
                    }
                    hint
                } else {
                    let line = config::links::entry_for(&link.path).unwrap_or_else(|| format!("\"{}\" = {{ target = \"...\" }}", link.path.display()));
                    config::links::declare_hint(&line)
                };
                return Err(Fatal::Message(format!("error: {} is read through {}, a link to {}, which is not declared; {}",
                    file.path.display(), link.path.display(), link.target.display(), hint)));
            }
            None => None,
        },
    };
    let Some(text) = bytes.and_then(|b| String::from_utf8(b).ok()) else {
        return Ok(Tier::new(&file.source, &file.path, Map::new())?);
    };
    let table = match text.parse::<toml::Table>() {
        Ok(table) => match microprotocol_sandbox::toolbox_config::toml_to_json(&toml::Value::Table(table)) {
            Value::Object(map) => map,
            _ => Map::new(),
        },
        Err(e) => return Err(Fatal::Message(format!("error: {} is not valid TOML: {}", file.path.display(),
                                                     microprotocol_sandbox::toolbox_config::toml_error(&text, &e, true)))),
    };
    Ok(Tier::new(&file.source, &file.path, table)?)
}

/// one tier's file read and checked, and whether it still names its `[agent]` table `[conversation]`; notes nothing
fn read_one(file: &TierFile) -> Fallible<(Tier, bool)> {
    let mut tier = read_tier(file)?;
    let legacy = normalise_agent_table(&mut tier.table);
    check_tables(&tier)?;
    Ok((tier, legacy))
}

/// the tiers of the microspace at `dotdir`, lowest precedence first, as a start there would read them, with no effect on
/// this session: nothing is noted (`file_of`, the legacy-table notes), safe mode is not consulted, and any file that
/// does not load is a refusal. A missing tier 1 runs on the binary's copy
pub fn read_chain(dotdir: &Path) -> Fallible<Vec<Tier>> {
    let mut tiers = Vec::new();
    // the suite's own links (the installer's) are declared before tier 1 is read: a misk install may link it
    install_links(&[]);
    for file in &config::tier_files(Some(dotdir)) {
        if file.source != config_tiers::TIER_GLOBAL && file.source != config_tiers::TIER_GLOBAL_LOCAL {
            install_links(&tiers);
        }
        if file.source == config_tiers::TIER_GLOBAL && check_defaults(read_text(&file.path).as_deref()) == Defaults::Missing {
            tiers.push(embedded_tier1(&file.path));
            continue;
        }
        tiers.push(read_one(file)?.0);
    }
    Ok(tiers)
}

/// tier 1 from the binary's copy, at the disk file's path
pub(super) fn embedded_tier1(path: &Path) -> Tier {
    Tier::new(config_tiers::TIER_GLOBAL, path, defaults_table()).expect("the shipped defaults pass the tier checks")
}

/// every tier this session reads, lowest precedence first, and tier 1's
/// state. `dotdir` is None for an anonymous session (tiers 1 and 2 alone).
/// A broken file stands as the session's refusal; in safe mode it is
/// recorded and left out whole (a broken tier 1 gives way to the binary's copy)
pub fn load(dotdir: Option<&Path>, problems: &mut Vec<String>) -> Fallible<(Vec<Tier>, Defaults)> {
    let files = config::tier_files(dotdir);
    LEGACY_TABLE_FILES.write().expect("tiers lock").clear();
    let mut tiers = Vec::new();
    let mut defaults = Defaults::Current;
    // the folders a start walks from, each resolved once (a link above one is none an agent planted)
    start_folders(dotdir);
    // the suite's own links (the installer's) are declared before tier 1 is read: a misk install may link it
    install_links(&[]);
    for file in &files {
        let tier1 = file.source == config_tiers::TIER_GLOBAL;
        if file.source != config_tiers::TIER_GLOBAL && file.source != config_tiers::TIER_GLOBAL_LOCAL {
            // the user's own links are declared before a file that may be one is read (the macrospace's `config.toml`)
            install_links(&tiers);
        }
        if tier1 {
            defaults = check_defaults(read_text(&file.path).as_deref());
            if defaults == Defaults::Missing {
                tiers.push(embedded_tier1(&file.path));
                continue;
            }
        }
        match safe_mode::attempt(load_one(file), &[], problems)? {
            Some(tier) => tiers.push(tier),
            None if tier1 => {
                defaults = Defaults::Replaced;
                tiers.push(embedded_tier1(&file.path));
            }
            None => {}
        }
    }
    install_links(&tiers);
    *LOADED.write().expect("tiers lock") = tiers.iter().rev().map(|t| (t.path.clone(), t.table.clone())).collect();
    Ok((tiers, defaults))
}

/// the folders a start walks from: the user's config folder, the macrospace's root, the microspace's root and its dotdir
fn start_folders(dotdir: Option<&Path>) {
    use microharness_convos::confined;
    install_reroutes();
    confined::add_start_folder(&config::config_dir());
    if let Some(macrospace) = microprotocol_util::macrospace_config_dir() {
        confined::add_start_folder(macrospace.parent().unwrap_or(&macrospace));
    }
    if let Some(dotdir) = dotdir {
        confined::add_start_folder(dotdir.parent().unwrap_or(dotdir));
        confined::add_start_folder(dotdir);
    }
}

/// a process that runs from last known good reads the user config's links through its own install (`install`); production
/// sets nothing, so every open is as given
fn install_reroutes() {
    let home = microprotocol_util::home_dir();
    let routes = crate::install::reroutes(crate::install::root(), &home, &config::config_dir(), microprotocol_util::macrospace_config_dir().as_deref());
    if !routes.is_empty() {
        microharness_convos::confined::set_rewrite(move |path| crate::install::apply(&routes, path));
    }
}

/// the links `tiers` declare, handed to the no-follow walk
pub(super) fn install_links(tiers: &[Tier]) {
    microharness_convos::confined::set_declared(config::links::load(tiers).0.walked());
}

/// a file's text through the no-follow walk; none when it is missing, unreadable, refused or not text
fn read_text(path: &Path) -> Option<String> {
    let bytes = match microharness_convos::confined::read_file(path) {
        Ok(bytes) => bytes,
        Err(e) => {
            if let Some(link) = microharness_convos::confined::link_refused(&e) {
                tracing::error!(target: "config", "{} is read through {}, a link to {}, which is not declared; it is read as missing",
                    path.display(), link.path.display(), link.target.display());
            }
            return None;
        }
    };
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests;
