//! Start-up checks and warnings: the microspace guard, transfer-dir sweep,
//! config warnings, the network announcement, and the --check report.


use microprotocol_util::pyfmt::repr_str;

use microharness_config::config::{self, Fallible, Fatal};
use microharness_events::events::{self, Event, Severity, Voice};
use microharness_config::exe;
use crate::tools::dispatch;

/// one warning line in the harness voice, separated from what came before
fn warn(text: String) {
    events::emit(Event::Notice { text: format!("[WARNING: {text}]"), voice: Voice::Harness, blank_after: false, separate: true, severity: Severity::Warning, });
}

/// one informational line in the harness voice
fn note(text: String) {
    events::emit(Event::Notice { text: format!("[{text}]"), voice: Voice::Harness, blank_after: false, separate: true, severity: Severity::Info, });
}

/// the session-start repair of the microspace's `.gitignore` (an anonymous session has none to repair), said as it is
fn repair_gitignore() {
    if microharness_config::anonymous::active() {
        return;
    }
    let dotdir = &config::cfg().microspace_dotdir;
    match crate::gitignore::notice(dotdir, &crate::gitignore::repair(dotdir)) {
        Some((text, true)) => warn(text),
        Some((text, false)) => note(text),
        None => {}
    }
}

/// a higher tier's wildcard shadowing tier 1's denies, as one line
pub(crate) fn shadow_text(s: &config::warnings::ShadowWarning) -> String {
    let label = config::tiers::tier_label(&s.source).unwrap_or("toolbox");
    let paths: Vec<String> = s.shadowed.iter().map(|p| repr_str(p)).collect();
    format!("{label} toolbox rule '{}' in {} shadows the shipped defaults' denies of {} --- a file wildcard decides where \
             it stands (fx-microtoolbox 1.75.0), so those denies never apply; narrow it to path rules", s.rule,
            s.file.display(), paths.join(", "))
}

const MISSING_PROMPT: &str = "no [agent] prompt in any config file --- the shipped defaults set one; add agent.prompt = \"...\" to config.local.toml (docs/functional-design.md)";
const MISSING_TAB_TITLE: &str = "no [agent.tab-title] template in any config file --- the shipped defaults set one; add [agent.tab-title] template = \"...\" to config.local.toml (docs/functional-design.md)";

/// the agent store must be the current one: a dotdir with `convos/` and no `agents/` refuses (the text names the
/// upgrade script and the path), and nothing is moved. For every mode that reads the store, after
/// `require_microspace`
pub fn require_current_store() -> Fallible<()> {
    match crate::conversation::unupgraded_store(&microprotocol_util::microspace_dotdir()) {
        Some(text) => Err(Fatal::Message(text)),
        None => Ok(()),
    }
}

/// the old store's agents moved into packages (docs/agent-packages.md in fx-microprotocol): done here only by a
/// harness that is not the macro one, and only while no live session holds any agent of the microspace (else at the
/// next start); each agent moved is an `agent` `moved` entry in the audit log, and the notices say what happened. A
/// microspace already on packages gets any package `.gitignore` line it lacks, at every start
pub fn migrate_old_store() {
    use microharness_events::events::{self, Event, Severity, Voice};
    let store = crate::conversation::store();
    store.top_up_gitignore();
    if !store.needs_migration() || store.any_live() {
        return;
    }
    let done = store.migrate(env!("CARGO_PKG_VERSION"), crate::audit::moved);
    let say = |text: String, severity: Severity| events::emit(Event::Notice { text, voice: Voice::Harness, blank_after: false, separate: false, severity });
    if !done.moved.is_empty() {
        say(format!("[moved {} agent(s) of the old store into packages (<name>.agent/ folders)]", done.moved.len()), Severity::Info);
    }
    // an agent whose package could not go where it was asked (a skipped folder, a nested microspace) says where it went
    for m in done.moved.iter().filter(|m| m.note.is_some()) {
        say(format!("[agent {} placed elsewhere: {}]", m.stamp, m.note.as_deref().unwrap_or_default()), Severity::Warning);
    }
    for (path, why) in &done.left {
        say(format!("[could not move {}: {why}; it stays where it is, and is tried again at the next start]", path.display()), Severity::Warning);
    }
}

/// refuse to start outside a microspace: the launch dir must already hold a
/// .microspace/ (the harness never creates one), unless `--anonymous` allowed
/// a plain folder (microharness_config::anonymous); never the home directory, flag or not
pub fn require_microspace() -> Fallible<()> {
    let root = microprotocol_util::freeze_microspace(None);
    let home = std::fs::canonicalize(microprotocol_util::home_dir()).unwrap_or_else(|_| microprotocol_util::home_dir());
    if std::path::Path::new(&root) == home {
        return Err(Fatal::Message(format!("error: refusing to run in the home directory ({root}) --- cd into a microspace first")));
    }
    if !microharness_config::anonymous::has_microspace() {
        if !microharness_config::anonymous::allowed() {
            return Err(Fatal::Message(format!(
                "error: {root} is not a microspace (no .microspace/ directory) --- cd into a microspace, \
                 run `fx-microharness --init MICROSPACE` here to create one, or pass --anonymous to open it as a plain folder"
            )));
        }
        // an anonymous root is readable through the global `$/` rule: one
        // holding the home directory would expose all of it, ~/.ssh included
        if home.starts_with(&root) {
            return Err(Fatal::Message(format!(
                "error: refusing to open {root} anonymously --- it holds the home directory ({}), and an anonymous \
                 agent's sandbox may read everything under its folder; open a folder inside it instead",
                home.display()
            )));
        }
    }
    Ok(())
}

/// an anonymous session's dotdir (with its tmp/, the TMPDIR it defaults to)
/// is made at startup: nothing else would make it before the tools need it
pub fn ensure_anonymous_dirs() {
    if microharness_config::anonymous::active() {
        let _ = std::fs::create_dir_all(config::cfg().microspace_dotdir.join("tmp"));
    }
}

pub fn missing_templates() -> Vec<&'static str> {
    let c = &config::cfg().conversation;
    let mut out = Vec::new();
    if c.prompt_template.is_empty() {
        out.push(MISSING_PROMPT);
    }
    if c.tab_title_template.is_empty() {
        out.push(MISSING_TAB_TITLE);
    }
    out
}

pub fn require_templates() -> Fallible<()> {
    match missing_templates().first() {
        Some(m) => Err(Fatal::Message(m.to_string())),
        None => Ok(()),
    }
}

/// the first fx-microtoolbox release that reports `rule-pattern` in `--features`, one name per line (mito's v1.130.0;
/// the release before it fails the flag)
const PATTERN_TOOLBOX_VERSION: &str = "1.130.0";

/// the gate on a pattern rule (a sandbox rule's `pattern`, since mitp v6.11.0): a toolbox that does not read `pattern`
/// takes the rule as its `path` alone, which is wider than the rule says, and leaving the rule out would fail open
/// against the config, so a chain with one starts only on a toolbox that reports `rule-pattern`. `features` is asked
/// only when `needed`
pub(crate) fn pattern_gate(needed: bool, features: impl FnOnce() -> Result<Vec<String>, String>) -> Result<(), String> {
    if !needed {
        return Ok(());
    }
    let feature = microprotocol_sandbox::policy::TOOLBOX_FEATURE_PATTERN;
    let why = match features() {
        Ok(listed) if listed.iter().any(|f| f == feature) => return Ok(()),
        Ok(listed) => format!("it reports {}", if listed.is_empty() { "no features".to_string() } else { listed.join(", ") }),
        Err(e) => e,
    };
    Err(format!("a sandbox rule has a `pattern`, and this fx-microtoolbox does not report `{feature}` ({why}); \
                 a toolbox that does not read it would apply the rule wider than it says, and the rule is never dropped. \
                 Install fx-microtoolbox {PATTERN_TOOLBOX_VERSION} or later, or remove the pattern rule from the config"))
}

/// the first fx-microtoolbox release that reports `path-anywhere` in `--features` (mito's v1.133.0)
const ANYWHERE_TOOLBOX_VERSION: &str = "1.133.0";

/// the gate on a `/**/` rule path (since mitp v6.20.0): a toolbox that does not compile it reads it as a literal path that
/// exists nowhere, so the shipped denies of every `secrets/` folder would match nothing, and the rule is never dropped. `features`
/// is asked only when `needed`
pub(crate) fn anywhere_gate(needed: bool, features: impl FnOnce() -> Result<Vec<String>, String>) -> Result<(), String> {
    if !needed {
        return Ok(());
    }
    let feature = microprotocol_sandbox::policy::TOOLBOX_FEATURE_ANYWHERE;
    let why = match features() {
        Ok(listed) if listed.iter().any(|f| f == feature) => return Ok(()),
        Ok(listed) => format!("it reports {}", if listed.is_empty() { "no features".to_string() } else { listed.join(", ") }),
        Err(e) => e,
    };
    Err(format!("a sandbox rule has a `/**/` path (the shipped denies of every secrets folder), and this fx-microtoolbox does not report \
                 `{feature}` ({why}); a toolbox that does not compile it would match nothing, and the rule is never dropped. \
                 Install fx-microtoolbox {ANYWHERE_TOOLBOX_VERSION} or later"))
}

/// refuse to start when the rule chain holds a pattern rule or a `/**/` path and the toolbox cannot read it (`pattern_gate`,
/// `anywhere_gate`); with no toolbox at all, the refusal says the install is broken, not that the toolbox is too old
pub fn require_toolbox_features() -> Fallible<()> {
    let rules = &config::cfg().toolbox.rules;
    let anywhere = rules.iter().any(|r| r.path.as_deref().and_then(microprotocol_sandbox::policy::anywhere_tail).is_some());
    if (anywhere || rules.iter().any(|r| r.pattern.is_some())) && !crate::tools::toolbox_installed() {
        return Err(Fatal::Message(format!("{} is not installed --- broken install", microprotocol::TOOLBOX_BIN)));
    }
    // the toolbox is asked once, however many gates want its answer
    let asked = std::cell::OnceCell::new();
    let features = || asked.get_or_init(crate::tools::toolbox_features).clone();
    pattern_gate(rules.iter().any(|r| r.pattern.is_some()), features).map_err(Fatal::Message)?;
    anywhere_gate(anywhere, features).map_err(Fatal::Message)?;
    let links = &config::cfg().toolbox.links;
    let takes = links_gate(!links.entries.is_empty(), features);
    crate::tools::set_takes_links(takes);
    // the installer's `current`: with a toolbox that does not fence it, and a rule that lets a command re-point it, the
    // walk stops following it too (set before any prompt file is read)
    let verdict = config::links::within_verdict(links, rules, takes.within, takes.installer_fenced);
    if !verdict.unfollow.is_empty() {
        config::links::stop_following_within(links, &verdict.unfollow);
    }
    for text in verdict.notices {
        warn(text);
    }
    // the path-only entries: this process fences them only with a toolbox that loads and fences them itself, whatever its
    // launcher passed; the walk follows one only once a `harness` line names it (`viewer::heard`)
    if links.path_only().next().is_some() {
        let verdict = config::links::path_only_verdict(links, &features().unwrap_or_default());
        if verdict.follow {
            config::links::toolbox_fences_path_only();
            // the hello went out before the toolbox was asked: say it again, naming the entries now fenced
            crate::ui::jsonl_mode::hello_again();
        }
        if let Some(text) = verdict.notice {
            warn(text);
        }
    }
    let (takes, warning) = env_lists_gate(features);
    crate::tools::set_takes_env_lists(takes);
    if let Some(text) = warning {
        warn(text);
    }
    Ok(())
}

/// a MICA run alone (its launch carried no `harness` line, and none has come): it writes its own record of the
/// path-only links it fences, before its first sandboxed process, and says which ones its walk won't follow alone
pub fn fence_alone() {
    if crate::ui::viewer::under_fxmacroscope() {
        return;
    }
    let links = &config::cfg().toolbox.links;
    let fenced = config::links::self_fenced(links);
    // none fenced: no record (it would add nothing to the set)
    if !fenced.is_empty() {
        if let Err(e) = crate::fenced_record::write(&crate::fenced_record::folder(), &fenced) {
            warn(format!("cannot write this MICA's record of its fenced links in {}: {e}", crate::fenced_record::folder().display()));
        }
    }
    if let Some(text) = config::links::alone_notice(links) {
        warn(text);
    }
}

/// the first fx-microtoolbox release known to report `env-lists` in `--features`
const ENV_LISTS_TOOLBOX_VERSION: &str = "1.140.4";

/// whether the toolbox is passed the env lists (`--env-lists`): only one that reports `env-lists` takes the flag. An older
/// one starts without them (it would fail an unknown flag), and its children inherit the whole environment: the second
/// value is the warning that says so
pub(crate) fn env_lists_gate(features: impl FnOnce() -> Result<Vec<String>, String>) -> (bool, Option<String>) {
    let feature = microprotocol_sandbox::env_lists::TOOLBOX_FEATURE_ENV_LISTS;
    let why = match features() {
        Ok(listed) if listed.iter().any(|f| f == feature) => return (true, None),
        Ok(listed) => format!("it reports {}", if listed.is_empty() { "no features".to_string() } else { listed.join(", ") }),
        Err(e) => e,
    };
    (false, Some(format!("this fx-microtoolbox does not report `{feature}` ({why}): its sandboxed children inherit the whole environment, \
                          secrets included. Install fx-microtoolbox {ENV_LISTS_TOOLBOX_VERSION} or later")))
}

/// what of the declared links the toolbox is passed (`--links`): only one that reports `declared-links` takes the flag, and an
/// older one starts without them (its sandbox judges a command by a link's real target, so nothing widens); the `within` entry
/// (the installer's `current`) goes only to one that also reports `within-links` (`config::links::within_verdict` says what
/// else follows). `features` is asked only when there are links to pass
pub(crate) fn links_gate(needed: bool, features: impl FnOnce() -> Result<Vec<String>, String>) -> crate::tools::TakesLinks {
    use microprotocol_sandbox::links::{TOOLBOX_FEATURE_LINKS, TOOLBOX_FEATURE_PATH_ONLY_LINKS, TOOLBOX_FEATURE_WITHIN_LINKS};
    let listed = if needed { features().unwrap_or_default() } else { Vec::new() };
    let has = |name: &str| listed.iter().any(|f| f == name);
    let links = has(TOOLBOX_FEATURE_LINKS);
    let within = links && has(TOOLBOX_FEATURE_WITHIN_LINKS);
    crate::tools::TakesLinks {
        links,
        within,
        installer_fenced: within && has(config::links::TOOLBOX_FEATURE_INSTALLER_LINKS_FENCED),
        path_only: links && has(TOOLBOX_FEATURE_PATH_ONLY_LINKS),
    }
}

/// the rules row may name the transfer dir before it exists: opened (and made) through the confined handle,
/// which every later use of the folder goes through; a link on the way is refused (`transfer::refusal`)
pub fn ensure_transfer_dir() {
    crate::transfer::open();
}

/// empty the transfer dir at start-up: promotion moves (never copies), so
/// anything left is a crashed tool run's orphan. the tracked .gitignore stays.
/// It is swept through the handle opened at start, never by a path: a link at the folder, or on the way to
/// it, is refused and said (nothing is deleted); a link inside it is unlinked and its target left
pub fn sweep_transfer_dir() {
    if let Some(why) = crate::transfer::refusal() {
        warn(why);
        return;
    }
    let cfg = config::cfg();
    if cfg.toolbox.transfer_outside {
        warn(format!("the transfer folder {} is outside the microspace: it hangs from {}, resolved at load, which is safe only if agents cannot write there",
                     cfg.toolbox.transfer_dir.display(), cfg.toolbox.transfer_anchor.display().to_string().escape_debug()));
    }
    let swept = crate::transfer::sweep();
    for (name, why) in &swept.failed {
        warn(format!("could not remove {} from the transfer folder: {why}", name.to_string_lossy()));
    }
    for (path, target) in &swept.links {
        warn(format!("a link in the transfer folder was unlinked, its target left alone: {} led to {}",
                     path.display().to_string().escape_debug(), target.display().to_string().escape_debug()));
    }
}

/// the curated-script interpreter: [toolbox] python-path, validated by the
/// config load and never searched for on PATH (none when the key is unset or
/// names a missing file: only the curated .py scripts then fail)
pub fn script_python() -> Option<String> {
    config::cfg().toolbox.python.clone()
}

/// the toolbox and the proxy ship from their own repositories, on their own
/// versions, like the cores: their handshakes' protocols are the
/// compatibility check, so only their presence is checked here
fn warn_missing_siblings() {
    for (name, fails) in [(microprotocol::TOOLBOX_BIN, "tool calls"), (microprotocol::PROXY_BIN, "network access")] {
        if exe::sibling(name).is_none() {
            warn(format!("{name} is not installed beside this binary --- {fails} will fail"));
        }
    }
}

/// the instruction and memory files other agents may write (the user config's and the macrospace's), when one changed since
/// this microspace last started (an anonymous session has no record to keep)
fn warn_changed_instruction_files() {
    use microprotocol_util::locations;
    if microharness_config::anonymous::active() {
        return;
    }
    let files = crate::instruction_files::watched(&locations::config_dir(), locations::macrospace_config_dir().as_deref());
    let rule_paths: Vec<std::path::PathBuf> = crate::conversation::rules::load_rules().into_iter().map(|r| r.path).collect();
    let files = crate::instruction_files::with_rules(files, &rule_paths, std::path::Path::new(&locations::microspace_root()));
    let state = crate::instruction_files::state_file(&locations::state_dir(), &locations::microspace_root());
    if let Some(text) = crate::instruction_files::changed_since_last_start(&state, &files) {
        warn(text);
    }
}

/// the microspace's `tmp/` is a link (or can't be opened without one): refused, so nothing is made or removed
/// in it, and said with where the link leads
fn warn_refused_tmp() {
    if let Some(text) = crate::conversation::store().tmp_refusal() {
        warn(text);
    }
}

pub fn print_warnings() -> Fallible<()> {
    for notice in config::tier_names::take_notes() {
        if notice.warning { warn(notice.text) } else { note(notice.text) }
    }
    repair_gitignore();
    crate::start_phases::mark("gitignore");
    warn_refused_tmp();
    warn_changed_instruction_files();
    warn_missing_siblings();
    let cfg = config::cfg();
    if let Some(finding) = microharness_config::anonymous::unreadable_finding(&cfg.toolbox.rules) {
        warn(finding);
    }
    if let Some(text) = config::tiers::defaults_warning(&cfg.defaults) {
        warn(text);
    }
    if let Some(text) = config::prompt_file::warning(&cfg.system_prompt_state) {
        warn(text);
    }
    for line in &cfg.toolbox.undefined {
        warn(line.clone());
    }
    // a repo's deliberate choice (a name it adds to env-pass): said, not warned of
    for line in &cfg.toolbox.notes {
        note(line.clone());
    }
    // a link in the prompt's sources that leads somewhere not declared: left out of the prompt
    for line in crate::conversation::rules::link_findings() {
        warn(line);
    }
    // the head denies are the harness's own, there with no config at all
    if cfg.toolbox.rules.len() <= cfg.toolbox.head_denies {
        warn("no [toolbox] rules configured in any config file (the shipped defaults, config.local.toml, or the \
              microspace's .microspace/config.toml) --- sandboxed commands and file reads will be denied".into());
    }
    // a rule from any tier but the shipped defaults says which
    let in_rules = |source: &str| config::tiers::tier_label(source).map(|l| format!(" ({l} toolbox rule)")).unwrap_or_default();
    for s in &cfg.warnings.symlinks {
        warn(format!("path in{} toolbox rules is a symlink: {}", in_rules(&s.source), repr_str(&s.path)));
    }
    for d in &cfg.warnings.dead_paths {
        warn(format!("path in{} toolbox rules does not exist: {}", in_rules(&d.source), repr_str(&d.path)));
    }
    for b in &cfg.warnings.bare_dirs {
        warn(format!("path in{} toolbox rules names a directory but has no trailing '/' --- it covers only that \
                                node, not its contents: {}", in_rules(&b.source), repr_str(&b.path)));
    }
    for r in &cfg.warnings.root_nodes {
        warn(format!("path in{} toolbox rules is the root '/' --- it covers only the root directory node, not \
                                its contents; did you mean '*'? {}", in_rules(&r.source), repr_str(&r.path)));
    }
    for o in &cfg.warnings.overrides {
        let where_ = config::tiers::tier_label(&o.source).map(|l| format!("{l} ")).unwrap_or_default();
        warn(format!("{where_}config overrides environment variable: {}={}", o.key, config::warnings::shown_value(&o.key, &o.host_value)));
    }
    // (a curated-script directory's source is its level, "global" or "microspace", not a tier)
    for (directory, where_, trust) in &cfg.warnings.trusted_script_writable {
        if trust != "unsafe" {
            warn(format!("{where_} curated-script directory {} is writable under the sandbox rules --- a \
                                    model-writable {trust}-scripts/ dir is a sandbox escape (its scripts run unsandboxed with no \
                                    approval); deny files-write there", directory.display()));
        } else {
            warn(format!("{where_} curated-script directory {} is writable under the sandbox rules --- a tampered \
                                    unsafe-scripts/ script could spoof a tool result or its stated purpose (it still runs \
                                    sandboxed); deny files-write there", directory.display()));
        }
    }
    if let Some(git) = &cfg.warnings.git_writable {
        warn(format!("{} is writable under the sandbox rules --- a planted hook or .git/config command runs on the \
                                host the next time git runs there (the git-* safe scripts need no approval); deny \
                                files-write there", git.display()));
    }
    for (file, rule) in &cfg.warnings.config_writable {
        warn(format!("{} is writable under the sandbox rules (the rule {rule}) --- only the harness's own denies at the head of the chain keep \
                       a command from changing what the levels hold; close the rule", file.display()));
    }
    for (folder, rule) in &cfg.warnings.foreign_writable {
        warn(format!("{} belongs to another microspace and is writable under the sandbox rules (the rule {rule}) --- a command could \
                       change what that microspace loads; close the rule", folder.display()));
    }
    for s in &cfg.warnings.shadowing_wildcards {
        warn(shadow_text(s));
    }
    for unknown in &cfg.warnings.unknown_keys {
        warn(unknown.clone());
    }
    for gate in crate::tools::slash_tools::gate_warnings() {
        warn(gate);
    }
    for note in &cfg.warnings.mcp {
        warn(format!("mcp: {note}"));
    }
    for warning in dispatch::startup_script_warnings().map_err(|e| Fatal::Message(e.0))? {
        warn(format!("script tool skipped --- {warning}"));
    }
    if let Some(problem) = python_notice() {
        warn(problem);
    }
    Ok(())
}

/// the one startup notice for a missing python-path: only when a curated .py
/// script exists to be hurt by it
pub(crate) fn python_notice() -> Option<String> {
    let problem = config::cfg().toolbox.python_problem.clone()?;
    dispatch::has_python_scripts().then(|| format!("curated .py scripts will fail --- {problem}"))
}

pub fn warn_unknown_prompt_tokens() {
    let unknown = &config::cfg().conversation.unknown_prompt_tokens;
    if !unknown.is_empty() {
        warn(format!("unknown token(s) in [agent] prompt, they will appear in the prompt verbatim: {}", unknown.join(", ")));
    }
}

pub fn warn_unknown_tab_title_tokens() {
    let unknown = &config::cfg().conversation.unknown_tab_title_tokens;
    if !unknown.is_empty() {
        warn(format!("unknown token(s) in [agent.tab-title] template, they will appear in the title verbatim: {}",
                     unknown.join(", ")));
    }
}

/// validate config and setup without starting a session; exit code 0 = clean,
/// 1 = something fatal, 2 = only degradations
pub fn check() -> i32 {
    // a parent-side fast exit: no front end is pinned here (the launcher's
    // pump is what draws a real session), so the report prints directly ---
    // the same lines and voices a drawn session would show
    let mut problems: Vec<(bool, String)> = Vec::new(); // (fatal, message)
    problems.extend(missing_templates().into_iter().map(|m| (true, m.to_string())));
    let provider = config::inference::flag_provider().unwrap_or_else(config::inference::default_provider_name);
    if config::inference::flag_provider().is_some() || config::inference::flag_model().is_some() {
        // --provider and --model, as a launch would take them
        if let Err(e) = crate::conversation::providers::bind_flag(&provider) {
            problems.push((true, e.to_string().trim_start_matches("error: ").to_string()));
        }
    }
    println!("provider: {provider}");
    let bound = config::inference::binding();
    if !bound.model.is_empty() {
        let id = config::inference::provider().model;
        let shown = if id == bound.model { id } else { format!("{} ({id})", bound.model) };
        let unlisted = if bound.configured { "" } else { " --- not in the config: sent to the endpoint as given" };
        println!("model: {shown}{unlisted}");
    }
    if let Some(tier) = config::inference::active_tier() {
        println!("tier: {tier}");
    }
    if microharness_config::anonymous::active() {
        println!("anonymous: $(microspace-config)/ is {}", config::cfg().microspace_dotdir.display());
    }
    if let Some(role) = crate::roles::check_role() {
        // `--check --role R` (161731): the tree below is as an agent with R would load it
        println!("role: {role}");
        let folders = crate::roles::existing_folders(&role);
        if folders.is_empty() {
            println!("role folders: no roles/{role}/ found at any level");
        }
        for folder in folders {
            println!("role folder: {}", folder.display());
        }
        // the role's tier stands in for a tier pin, as `resolved_from` applies it; the config's own `tier:` is above
        let role_config = crate::roles::config();
        if let Some(tier) = &role_config.tier {
            let pick = crate::conversation::providers::resolved_from(&crate::conversation::meta::Meta::default()).pick;
            let model = pick.model.as_deref().map(|m| format!(", model {m}")).unwrap_or_default();
            println!("tier: {tier} (role {role}){model}");
        }
        if !role_config.always.is_empty() {
            println!("role tools always: {}", role_config.always.join(", "));
        }
        problems.extend(role_config.warnings.iter().map(|w| (false, format!("role {role}: {w}"))));
        // a rule or skill of the role defined at a second place refuses that agent's start
        problems.extend(crate::roles::clashes(&role).into_iter().map(|c| (true, c.trim_start_matches("error: ").to_string())));
    }
    if let Err(e) = config::inference::api_key() {
        // a degradation: the session starts without it, and `/provider` can switch away
        problems.push((false, format!("api key for provider '{provider}': {e}")));
    }
    // the links the installer makes, which microskills' gate compares with its own list (041502); tier 1 and the prompt are two
    println!("installer links: {}", microprotocol_sandbox::links::INSTALLER_LINKS.iter().map(|(name, _)| *name).collect::<Vec<_>>().join(" "));
    for file in [config::global_config_file(), config::prompt_file::path()] {
        match std::fs::read_link(&file) {
            Ok(target) => {
                // the header names the microskills version that shipped the file
                let header = std::fs::read_to_string(&file).ok().and_then(|t| t.lines().next().map(str::to_string)).unwrap_or_default();
                println!("linked: {} -> {} ({header})", file.display(), target.display());
            }
            Err(_) if file.is_file() => println!("not linked: {} is a regular file; a microskills install links it", file.display()),
            Err(_) => {}
        }
    }
    let cfg = config::cfg();
    if let Some(text) = config::tiers::defaults_warning(&cfg.defaults) {
        problems.push((false, text));
    }
    if let Some(text) = config::prompt_file::warning(&cfg.system_prompt_state) {
        problems.push((false, text));
    }
    // what would refuse a start: fatal here, so the report ends with a failing code
    problems.extend(cfg.refusals.iter().map(|r| (true, r.trim_start_matches("error: ").to_string())));
    problems.extend(cfg.toolbox.undefined.iter().map(|u| (false, u.clone())));
    for s in &cfg.warnings.symlinks {
        problems.push((false, format!("toolbox rules, symlink: {}", repr_str(&s.path))));
    }
    for d in &cfg.warnings.dead_paths {
        problems.push((false, format!("toolbox rules, missing path: {}", repr_str(&d.path))));
    }
    for b in &cfg.warnings.bare_dirs {
        problems.push((false, format!("toolbox rules, bare dir: {}", repr_str(&b.path))));
    }
    for r in &cfg.warnings.root_nodes {
        problems.push((false, format!("toolbox rules, root node only (did you mean '*'?): {}", repr_str(&r.path))));
    }
    for o in &cfg.warnings.overrides {
        problems.push((false, format!("config overrides environment variable: {}={}", o.key, config::warnings::shown_value(&o.key, &o.host_value))));
    }
    for (directory, where_, trust) in &cfg.warnings.trusted_script_writable {
        let risk = if trust == "unsafe" { "tool-spoof risk".to_string() } else { format!("{trust}-scripts escape") };
        problems.push((false, format!("{where_} curated-script directory {} is writable under the sandbox rules (a {risk})", directory.display())));
    }
    problems.extend(cfg.warnings.shadowing_wildcards.iter().map(|s| (false, shadow_text(s))));
    problems.extend(cfg.warnings.unknown_keys.iter().map(|u| (false, u.clone())));
    problems.extend(crate::tools::slash_tools::gate_warnings().into_iter().map(|g| (false, g)));
    problems.extend(cfg.warnings.mcp.iter().map(|n| (false, format!("mcp: {n}"))));
    if let Some(git) = &cfg.warnings.git_writable {
        problems.push((false, format!("{} is writable under the sandbox rules (a git-hook escape)", git.display())));
    }
    problems.extend(cfg.warnings.config_writable.iter().map(|(f, rule)| (false, format!("{} is writable under the sandbox rules (the rule {rule})", f.display()))));
    problems.extend(cfg.warnings.foreign_writable.iter().map(|(f, rule)| (false, format!("{} belongs to another microspace and is writable under the sandbox rules (the rule {rule})", f.display()))));
    if cfg.toolbox.rules.len() <= cfg.toolbox.head_denies {
        problems.push((false, "no [toolbox] rules configured --- sandboxed commands and file reads will be denied".into()));
    }
    if let Some(finding) = microharness_config::anonymous::unreadable_finding(&cfg.toolbox.rules) {
        problems.push((false, finding));
    }
    match microprotocol_sandbox::scripts::script_dirs_for("run-unsafe-script").map_err(microprotocol_sandbox::scripts::ScriptCollisionError).and_then(|dirs| microprotocol_sandbox::scripts::load_scripts(&dirs)) {
        Ok((scripts, warnings)) => {
            problems.extend(warnings.into_iter().map(|w| (false, w)));
            if scripts.is_empty() {
                problems.push((true, "no curated unsafe-scripts found --- the file/web tools would be missing".into()));
            }
        }
        Err(e) => problems.push((true, e.0)),
    }
    for name in [microprotocol::TOOLBOX_BIN, microprotocol::PROXY_BIN] {
        if exe::sibling(name).is_none() {
            problems.push((true, format!("{name} is not installed beside {}", microprotocol::AGENT_BIN)));
        }
    }
    if let Some(problem) = python_notice() {
        problems.push((false, problem));
    }
    if let (_, Some(problem)) = env_lists_gate(crate::tools::toolbox_features) {
        problems.push((false, problem));
    }
    if !microharness_config::anonymous::active() {
        let dotdir = &cfg.microspace_dotdir;
        for path in crate::gitignore::unignored_local(dotdir) {
            let shown = path.strip_prefix(dotdir).unwrap_or(&path).display().to_string();
            problems.push((false, format!("{} is this machine's own (a .local name) but git does not ignore it --- add \"/{shown}\" to \
                                          {}", path.display(), dotdir.join(".gitignore").display())));
        }
    }
    problems.extend(crate::conversation::rules::check_rules().into_iter().map(|f| (false, f)));
    let prompt = crate::conversation::rules::prompt_check();
    problems.extend(prompt.links.into_iter().map(|f| (false, f)));
    let undeclared = undeclared_links(&cfg.toolbox.undeclared, &prompt.undeclared);
    problems.extend(prompt.built.warnings.iter().map(|f| (false, f.clone())));
    problems.extend(prompt.built.no_parent.iter().map(|p| (false, format!("{} has no @parent line: it replaces the harness text and every broader file", p.display()))));
    problems.extend(prompt.built.unreached.iter().map(|p| (false, format!("{} is a prompt file no line reaches", p.display()))));
    if let Some(e) = &prompt.built.error {
        problems.push((true, format!("the prompt's recipe is broken, so the binary's copy of the system prompt is used: {e}")));
    }
    // what a sandboxed child does not inherit: the names alone, never a value
    let dropped = config::toolbox::dropped_lines(&microprotocol_sandbox::toolbox_config::environ(), &cfg.toolbox.env_lists);
    // and what a repo passes on purpose: notes, not problems, so the exit code is left alone
    for line in dropped.iter().chain(&cfg.toolbox.notes) {
        println!("{line}");
    }
    if !dropped.is_empty() || !cfg.toolbox.notes.is_empty() {
        println!();
    }
    println!("Levels:");
    for line in config::clashes::current_levels_table(&config::cfg().microspace_dotdir, microharness_config::anonymous::active()) {
        println!("  {line}");
    }
    println!();
    println!("Prompt:");
    for line in prompt.built.tree.iter().map(|l| format!("  {}{} --- {}", "  ".repeat(l.depth), l.text, l.note)) {
        println!("{line}");
    }
    println!();
    // harmless, so a note, not a finding: the exit code is left alone. Before `Links:`, so a path in both is deleted before
    // its new line is added (two lines for one path would be a duplicate TOML key)
    let unused = config::links::unused(&cfg.toolbox.links);
    if !unused.is_empty() {
        println!("Unused links: these [toolbox.links] entries in {} no longer match the link on disk, so they declare nothing; \
                  you may delete them (a path the Links: list names too: replace its line with that one):",
                 microprotocol_sandbox::config_tiers::global_local_config_file().display());
        for line in &unused {
            println!("  {line}");
        }
        println!();
    }
    if !undeclared.is_empty() {
        println!("Links: to declare the links met, add under [toolbox.links] in {}:", microprotocol_sandbox::config_tiers::global_local_config_file().display());
        for line in &undeclared {
            println!("  {line}");
        }
        println!();
    }
    for (n, (fatal, message)) in problems.iter().enumerate() {
        if n > 0 {
            println!(); // the console's separator: one blank between findings
        }
        if *fatal {
            println!("\x1b[92m[FATAL: {message}]\x1b[0m");
        } else {
            println!("\x1b[92m[WARNING: {message}]\x1b[0m");
        }
    }
    let fatal_count = problems.iter().filter(|(f, _)| *f).count();
    let degrade_count = problems.len() - fatal_count;
    if problems.is_empty() {
        println!("--check: all clear");
    } else {
        println!("--check: {} finding(s): {fatal_count} fatal, {degrade_count} degradation(s)", problems.len());
    }
    if fatal_count > 0 { 1 } else if degrade_count > 0 { 2 } else { 0 }
}

/// the `[toolbox.links]` lines `--check` lists: the toolbox's, then the prompt reader's, each once
fn undeclared_links(toolbox: &[String], prompt: &[String]) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    toolbox.iter().chain(prompt).filter(|line| seen.insert(line.as_str())).cloned().collect()
}

/// tests/test_cli.py: the transfer sweep is best-effort
#[cfg(test)]
mod tests {
    use super::*;

    /// a stand-in `fx-microtoolbox` that runs `body` for `--features`
    fn stub_script(dir: &std::path::Path, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("fx-microtoolbox");
        std::fs::write(&path, format!("#!/bin/bash\n[ \"$1\" = --features ] || exit 9\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        *crate::tools::hooks::TOOLBOX.lock().unwrap() = Some(path);
    }

    /// a stand-in `fx-microtoolbox` for `--features`: prints `stdout` as it is and exits `code`
    fn stub_toolbox(dir: &std::path::Path, stdout: &str, code: i32) {
        std::fs::write(dir.join("features.out"), stdout).unwrap();
        stub_script(dir, &format!("cat '{}'\nexit {code}", dir.join("features.out").display()));
    }

    #[test]
    fn an_old_toolbox_gets_no_links() {
        let dir = tempfile::tempdir().unwrap();
        let links = [microprotocol_sandbox::links::DeclaredLink { path: "/a/rules".into(), target: Some("/b/rules".into()), within: None, secret: None }];
        // a toolbox that reports `declared-links` takes them
        stub_toolbox(dir.path(), "rule-pattern\ndeclared-links\n", 0);
        let takes = links_gate(true, crate::tools::toolbox_features);
        assert!(takes.links && !takes.within, "{takes:?}");
        let argv = crate::tools::links_argv(takes.links, &links);
        assert_eq!(argv.first().map(String::as_str), Some("--links"), "{argv:?}");
        assert!(argv[1].contains("/a/rules"), "{argv:?}");
        // one that does not, or fails the flag, gets none
        for (stdout, code) in [("rule-pattern\npath-anywhere\n", 0), ("{\"error\":\"unknown flag --features\"}", 2)] {
            stub_toolbox(dir.path(), stdout, code);
            assert!(!links_gate(true, crate::tools::toolbox_features).links, "{stdout}");
            assert!(crate::tools::links_argv(false, &links).is_empty());
        }
        // with nothing to pass, the toolbox is not asked
        assert!(!links_gate(false, || panic!("asked with no links")).links);
        assert!(crate::tools::links_argv(true, &[]).is_empty());
        *crate::tools::hooks::TOOLBOX.lock().unwrap() = None;
    }

    #[test]
    fn only_a_toolbox_with_within_links_gets_current() {
        let dir = tempfile::tempdir().unwrap();
        // one with both features takes the `within` entry
        stub_toolbox(dir.path(), "declared-links\nwithin-links\n", 0);
        let takes = links_gate(true, crate::tools::toolbox_features);
        assert!(takes.links && takes.within && !takes.installer_fenced, "{takes:?}");
        // one that also reports `installer-links-fenced` fences wow's `current` too
        stub_toolbox(dir.path(), "declared-links\nwithin-links\ninstaller-links-fenced\n", 0);
        assert!(links_gate(true, crate::tools::toolbox_features).installer_fenced);
        // one with `declared-links` alone takes the rest, not `current` (`within_verdict` says what start-up says)
        stub_toolbox(dir.path(), "declared-links\n", 0);
        let takes = links_gate(true, crate::tools::toolbox_features);
        assert!(takes.links && !takes.within, "{takes:?}");
        // `within-links` without `declared-links` takes nothing
        stub_toolbox(dir.path(), "within-links\n", 0);
        assert_eq!(links_gate(true, crate::tools::toolbox_features), crate::tools::TakesLinks::default());
        *crate::tools::hooks::TOOLBOX.lock().unwrap() = None;
    }

    #[test]
    fn only_a_toolbox_that_reports_env_lists_gets_them() {
        let dir = tempfile::tempdir().unwrap();
        let lists = config::toolbox::EnvLists { default: vec!["PATH".into()], pass: vec!["FX_X".into()], user_named: vec![] };
        stub_toolbox(dir.path(), "rule-pattern\ndeclared-links\nenv-lists\n", 0);
        let (takes, warning) = env_lists_gate(crate::tools::toolbox_features);
        assert!(takes && warning.is_none(), "{warning:?}");
        let argv = crate::tools::env_lists_argv(takes, &lists);
        assert_eq!(argv[0], "--env-lists");
        assert_eq!(microprotocol_sandbox::env_lists::lists_from_json(&argv[1]).unwrap(), lists);
        // even empty lists go: they pass nothing
        assert_eq!(crate::tools::env_lists_argv(true, &Default::default()).len(), 2);
        // and the transfer dir as an option, not a row (it takes `--transfer-dir` since 1.140.0)
        let transfer = std::path::Path::new("/ms/.microspace/transfer");
        assert_eq!(crate::tools::transfer_dir_argv(takes, transfer), ["--transfer-dir", "/ms/.microspace/transfer"]);
        // one that does not report it, or fails the flag, gets no flag, and the start says why
        for (stdout, code) in [("rule-pattern\ndeclared-links\n", 0), ("{\"error\":\"unknown flag --features\"}", 2)] {
            stub_toolbox(dir.path(), stdout, code);
            let (takes, warning) = env_lists_gate(crate::tools::toolbox_features);
            let warning = warning.expect("a warning");
            assert!(!takes && warning.contains("env-lists") && warning.contains(ENV_LISTS_TOOLBOX_VERSION), "{warning}");
            assert!(crate::tools::env_lists_argv(takes, &lists).is_empty());
            assert!(crate::tools::transfer_dir_argv(takes, transfer).is_empty(), "an older toolbox reads the row");
        }
        *crate::tools::hooks::TOOLBOX.lock().unwrap() = None;
    }

    #[test]
    fn check_lists_each_undeclared_link_once() {
        let (a, b) = ("\"/a\" = { target = \"/b/\" }".to_string(), "\"/c\" = { target = \"/d\" }".to_string());
        assert_eq!(undeclared_links(&[a.clone(), b.clone()], &[b.clone(), a.clone()]), [a, b]);
    }

    #[test]
    fn the_pattern_gate_asks_only_when_a_pattern_rule_is_held() {
        assert!(pattern_gate(false, || panic!("asked with no pattern rule")).is_ok());
        assert!(pattern_gate(true, || Ok(vec!["x".into(), "rule-pattern".into()])).is_ok());
    }

    #[test]
    fn the_pattern_gate_refuses_a_toolbox_without_the_feature_and_names_the_version() {
        for answer in [Ok(vec![]), Ok(vec!["other".to_string()]), Err("flag unknown".to_string())] {
            let e = pattern_gate(true, || answer).unwrap_err();
            assert!(e.contains("rule-pattern") && e.contains(PATTERN_TOOLBOX_VERSION) && e.contains("never dropped"), "{e}");
        }
    }

    #[test]
    fn the_anywhere_gate_asks_only_when_an_anywhere_rule_is_held() {
        let feature = microprotocol_sandbox::policy::TOOLBOX_FEATURE_ANYWHERE;
        assert!(anywhere_gate(false, || panic!("asked with no `/**/` rule")).is_ok());
        assert!(anywhere_gate(true, || Ok(vec!["x".into(), feature.to_string()])).is_ok());
    }

    #[test]
    fn the_anywhere_gate_refuses_a_toolbox_without_the_feature_and_names_the_version() {
        let feature = microprotocol_sandbox::policy::TOOLBOX_FEATURE_ANYWHERE;
        for answer in [Ok(vec![]), Ok(vec!["rule-pattern".to_string()]), Err("flag unknown".to_string())] {
            let e = anywhere_gate(true, || answer).unwrap_err();
            assert!(e.contains(feature) && e.contains(ANYWHERE_TOOLBOX_VERSION) && e.contains("never dropped"), "{e}");
        }
    }

    #[test]
    fn features_are_read_one_trimmed_name_per_line_and_nothing_else() {
        let env = microharness_config::config::tests::test_env();
        for (stdout, want) in [("a\nrule-pattern\n", true), ("rule-pattern", true), ("  rule-pattern  \r\n\nb\n", true),
                               ("a rule-pattern\n", false), ("a,rule-pattern\n", false), ("[\"rule-pattern\"]\n", false),
                               ("{\"features\":[\"rule-pattern\"]}\n", false), ("a b\n", false), ("", false)] {
            stub_toolbox(&env.root, stdout, 0);
            assert_eq!(pattern_gate(true, crate::tools::toolbox_features).is_ok(), want, "{stdout:?}");
        }
    }

    #[test]
    fn a_toolbox_that_does_not_answer_in_time_is_killed() {
        let env = microharness_config::config::tests::test_env();
        let pid_file = env.root.join("features.pid");
        // the child is slow to start, as on a loaded machine: it can be killed before it writes its pid
        stub_script(&env.root, &format!("sleep 1\necho $$ > '{}'\nexec sleep 30", pid_file.display()));
        for millis in [300u64, 1000, 3000, 10000] {
            let started = std::time::Instant::now();
            let e = crate::tools::features_within(std::time::Duration::from_millis(millis)).unwrap_err();
            assert!(e.contains("gave no answer"), "{e}");
            assert!(started.elapsed() < std::time::Duration::from_millis(millis) + std::time::Duration::from_secs(10), "waited for the child");
            if pid_file.exists() {
                break;
            }
        }
        let pid = std::fs::read_to_string(&pid_file).unwrap();
        let alive = std::process::Command::new("kill").args(["-0", pid.trim()]).output().unwrap().status.success();
        assert!(!alive, "the --features child {pid} is still running");
    }

    #[test]
    fn an_old_toolbox_that_fails_the_flag_stops_the_start() {
        let env = microharness_config::config::tests::test_env();
        stub_toolbox(&env.root, r#"{"error": "unknown flag --features"}"#, 2);
        let e = pattern_gate(true, crate::tools::toolbox_features).unwrap_err();
        assert!(e.contains("unknown flag --features") && e.contains(PATTERN_TOOLBOX_VERSION), "{e}");
    }

    #[test]
    fn sweep_survives_a_stuck_entry() {
        // the dir itself unreadable (a file in its place), then a symlink to a
        // directory, which is unlinked, never followed
        let env = microharness_config::config::tests::test_env();
        let _g = env.enter();
        crate::reload_config().unwrap();
        let transfer = config::cfg().toolbox.transfer_dir.clone();
        std::fs::write(&transfer, "not a dir").unwrap();
        sweep_transfer_dir(); // must not fail
        std::fs::remove_file(&transfer).unwrap();
        ensure_transfer_dir();
        let keep = env.root.join("keep");
        std::fs::create_dir(&keep).unwrap();
        std::fs::write(keep.join("precious"), "x").unwrap();
        std::os::unix::fs::symlink(&keep, transfer.join("link")).unwrap();
        sweep_transfer_dir();
        assert!(!transfer.join("link").exists() && keep.join("precious").exists());
        assert!(missing_templates().is_empty());
        assert!(require_templates().is_ok());
    }
}
