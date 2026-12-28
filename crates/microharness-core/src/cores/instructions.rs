//! The instruction files in a turn's context (docs/instructions-pieces.md; fx-agents-arch's
//! `2026-12-06-150310-volatile-text-out-of-prompt-design.md`, miha-2): the files the recipe brings in are not in the system
//! prompt but ride as `<instructions>` blocks in the context of a turn, so an edit never rewrites the cached prompt.
//!
//! - **What the conversation holds** is read from its record, not kept apart: the `user` entries of the current segment,
//!   less the ones retracted and the copies a compaction carried over, each with the `instructions` it carried; the newest
//!   copy of an id wins. A compaction or a clear opens a segment with none, so the next turn dumps the whole set
//! - **Each turn** compares the pieces as they are now with that: the whole set when the conversation holds none, else the
//!   pieces that are new or changed, and a removal block for one that is gone
//! - **A changed file goes as a diff** (081940, docs/instructions-pieces.md "The diff"): the unified diff against the text the
//!   conversation holds, when the core claims `instructions-diff` and `choose` finds the diff small; else whole. The text held
//!   is read from the record too, each saved diff applied in order (`chain_from`), so the record can never be ahead of what
//!   the agent saw, and a diff that does not apply drops its key (sent whole next, logged)
//! - **A compaction inside a turn** replaces the blocks with a summary: the whole set rides after the next tool result
//!   that can carry it (not an error, no attachment), under a `[harness: instructions re-sent ...]` line (`attach_resend`, in
//!   `link::OneCall::finish`); `on_tool_result` checks that the line reached the model, and a lost set is sent whole next turn
//! - **A tool result** has its `<instructions` tags escaped (`escape_result`), except `read-file`'s, whose text agents copy
//!   into an edit

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use microprotocol::context;
use microprotocol::instructions_diff;
use microprotocol::entry::{Entry, Instructions, KIND_EMERGENCY, KIND_EMERGENCY_CLEAR, KIND_EMERGENCY_COMPACTION, KIND_RETRACT, KIND_USER, KIND_COMPACTION, KIND_NOTICE, KIND_SESSION};
use microprotocol_sandbox::config_tiers::sha256_hex;
use microprotocol_util::sessionlog;
use serde_json::json;

use crate::conversation::rules;
use microharness_config::config;
use microharness_events::events::{self, Event, Severity, Voice};
use microharness_events::record;

/// whether the running core applies diff blocks: false from its spawn until its `ready` claims `instructions-diff`
static READS_DIFFS: AtomicBool = AtomicBool::new(false);

/// whether the running core applies diff blocks, so a changed file may go as a diff
pub fn reads_diffs() -> bool {
    READS_DIFFS.load(Ordering::SeqCst)
}

/// whether the running core reads the blocks: true from its spawn until its `ready` says it does not claim the feature
static READS_BLOCKS: AtomicBool = AtomicBool::new(true);

/// the feature a core claims in `ready` when it reads the `deferred-tools` piece instead of keeping a list of its own
/// (113149, milo-1): the id of the piece too
pub use microprotocol::core_wire::FEATURE_DEFERRED_TOOLS;

/// whether the `configure` the core gets says the piece will come (`CoreConfig::deferred_tools`): true from its spawn until
/// its `ready` fails to claim `deferred-tools`, when `configure` is sent again without it (the core keeps its own list)
static ASKS_DEFERRED: AtomicBool = AtomicBool::new(true);

/// whether `configure` for `core` says the `deferred-tools` piece will be sent: only a core that reads blocks and
/// could claim it (milo; Claude Code lists deferred tools itself)
pub fn says_deferred(core: super::Core) -> bool {
    core == super::Core::Micro && reads_blocks() && ASKS_DEFERRED.load(Ordering::SeqCst)
}

/// whether the running core claims `deferred-tools`: false from its spawn until its `ready` claims it. One that does not
/// (Claude Code, an older milo) lists the deferred tools its own way, so the piece would say it twice
static LISTS_DEFERRED: AtomicBool = AtomicBool::new(false);

/// whether the running core reads the `deferred-tools` piece
pub fn lists_deferred() -> bool {
    LISTS_DEFERRED.load(Ordering::SeqCst)
}

/// a core is about to start: it is taken to read the blocks until its `ready` says otherwise
pub fn core_starting() {
    READS_BLOCKS.store(true, Ordering::SeqCst);
    READS_DIFFS.store(false, Ordering::SeqCst);
    LISTS_DEFERRED.store(false, Ordering::SeqCst);
    ASKS_DEFERRED.store(true, Ordering::SeqCst);
}

/// the `deferred-tools` piece (113149): one `name: when` line per deferred tool of `list`, grouped by server
/// (`microprotocol::mcp::catalogue`), at level `all` like the skills list. None when the list defers nothing
pub fn deferred_tools_piece(list: &[serde_json::Value]) -> Option<Instructions> {
    let entries: Vec<(&str, String)> = list.iter().filter_map(|definition| {
        let (defer, when) = microprotocol::mcp::search_fields_of(definition);
        let function = &definition["function"];
        let description = function["description"].as_str().unwrap_or("");
        defer.then(|| (function["name"].as_str().unwrap_or(""), microprotocol::mcp::when_line(&when, description)))
    }).collect();
    if entries.is_empty() {
        return None;
    }
    Some(Instructions { id: FEATURE_DEFERRED_TOOLS.into(), level: "all".into(), path: FEATURE_DEFERRED_TOOLS.into(),
                        text: microprotocol::mcp::catalogue(entries), ..Default::default() })
}

/// the pieces as they are now: the recipe's, and the deferred-tools list when the running core reads it
fn pieces_now(base: &str) -> (String, Vec<Instructions>) {
    let (stable, mut now) = rules::build_split(base);
    if lists_deferred() {
        now.extend(deferred_tools_piece(&crate::tools::dispatch::model_tools()));
    }
    (stable, now)
}

/// whether the running core reads the blocks
pub fn reads_blocks() -> bool {
    READS_BLOCKS.load(Ordering::SeqCst)
}

/// the core's `ready`, as a line: whether it claims the `instructions` feature. One that does not (an older core, or one
/// whose `ready` does not read) is given the files in its prompt, so nothing is ever lost. True when this changes the
/// answer to false, so the caller sends the folded prompt. Also true when the core does not claim `deferred-tools`
/// after the first `configure` said the piece would come, so the caller sends `configure` again without it
pub fn ready_seen(core: super::Core, ready: &serde_json::Value) -> bool {
    let ready_line = microprotocol::core_wire::Ready::from_line(ready);
    READS_DIFFS.store(ready_line.as_ref().is_some_and(|r| r.claims(microprotocol::core_wire::FEATURE_INSTRUCTIONS_DIFF)), Ordering::SeqCst);
    let lists = ready_line.as_ref().is_some_and(|r| r.claims(FEATURE_DEFERRED_TOOLS));
    LISTS_DEFERRED.store(lists, Ordering::SeqCst);
    // the first `configure` said the piece would come; a core that does not claim it keeps its own list, and is told again
    let unasked = !lists && core == super::Core::Micro && ASKS_DEFERRED.swap(false, Ordering::SeqCst);
    if unasked {
        sessionlog::log("deferred-tools-unclaimed", json!({"core": core.name(), "why": "the core's ready does not claim `deferred-tools`: it keeps its own list"}));
    }
    let claims = ready_line.is_some_and(|r| r.claims(microprotocol::core_wire::FEATURE_INSTRUCTIONS));
    if claims || !READS_BLOCKS.swap(false, Ordering::SeqCst) {
        return unasked;
    }
    sessionlog::log("instructions-folded", json!({"core": core.name(), "why": "the core's ready does not claim `instructions`: its files ride in the prompt"}));
    true
}

/// the prompt of a core that reads no blocks: the whole text, and a line saying where the files are
pub fn folded(whole: String) -> String {
    format!("{whole}\n\n(This core reads no `<instructions>` blocks: the instruction files above are in this prompt, and your turn context carries none.)\n")
}

/// the whole set a compaction in this turn re-sent, and the segment it went into: it counts as held until the segment ends
static RESENT: Mutex<Option<Resent>> = Mutex::new(None);

/// a re-sent set: the context it went into (`segment_of`), and each id's text
type Resent = (Option<String>, HashMap<String, String>);

/// the call whose result carries the re-sent set: its id, its tool and the characters sent
static CARRIER: Mutex<Option<(String, String, usize)>> = Mutex::new(None);

/// the first line of a re-sent set, named once for `attach_resend` and `on_tool_result`
const RESEND_LINE: &str = "[harness: instructions re-sent: a compaction in this turn replaced the earlier ones with its summary; these are the latest copies]";

/// where the model's context starts in the segment: after the latest emergency mark when on that provider, else at its top
fn context_start(entries: &[Entry], emergency: bool) -> usize {
    match emergency {
        true => entries.iter().rposition(|e| matches!(e.kind(), KIND_EMERGENCY | KIND_EMERGENCY_CLEAR | KIND_EMERGENCY_COMPACTION)).map_or(0, |i| i + 1),
        false => 0,
    }
}

/// what names that context: its opening entry (its mark, or the segment's first entry), as its seq and a hash of its line.
/// The seq alone is not enough: every segment's record starts again at seq 1 (002012). A compaction, a clear or a mark
/// gives another. None (an entry with no seq) names nothing, and matches nothing
fn segment_of(entries: &[Entry], emergency: bool) -> Option<String> {
    let opening = match context_start(entries, emergency) {
        0 => entries.first()?,
        from => &entries[from - 1],
    };
    opening.seq().map(|seq| format!("{seq}:{}", sha256_hex(&opening.to_line())))
}

/// what the context holds: the re-sent set when it went into this very context, and over it the entries' own copies, which
/// came after it (a re-send rides the first tool result after the compaction that opened the segment)
#[cfg(test)]
fn held_with(entries: &[Entry], emergency: bool, resent: Option<&Resent>) -> HashMap<String, String> {
    chain_with(entries, emergency, resent).texts
}

/// `held_with`, and how each key got there
fn chain_with(entries: &[Entry], emergency: bool, resent: Option<&Resent>) -> Chain {
    let mut base = HashMap::new();
    if let Some((Some(segment), files)) = resent {
        if segment_of(entries, emergency).as_ref() == Some(segment) {
            base.extend(files.clone());
        }
    }
    chain_from(base, entries, emergency)
}

/// the text the context holds of each key, and how many diffs came after the key's last whole copy (081940)
#[derive(Debug, Default, PartialEq)]
struct Chain {
    texts: HashMap<String, String>,
    diffs: HashMap<String, usize>,
    /// keys whose saved diff did not apply (its `from` was not the held text's hash, or it did not fit): the key is held
    /// no more, so the next dump sends it whole
    broken: Vec<String>,
}

/// the text of a removal block: it replaces the last copy of a file or list that is gone
pub const REMOVED: &str = "[removed: this file or list is gone; ignore its earlier copy]";

/// a compaction inside the running turn waits for the next tool result to re-send the whole set
static RESEND: AtomicBool = AtomicBool::new(false);

/// the newest text of each id the entries' `user` turns carried, in the segment's context
#[cfg(test)]
fn held(entries: &[Entry], emergency: bool) -> HashMap<String, String> {
    chain_from(HashMap::new(), entries, emergency).texts
}

/// the record read through, from `base` (the texts a re-send put in the context): a whole copy replaces, a diff is applied
fn chain_from(base: HashMap<String, String>, entries: &[Entry], emergency: bool) -> Chain {
    let withdrawn: Vec<u64> = entries.iter().filter(|e| e.kind() == KIND_RETRACT).filter_map(|e| e.get("of").and_then(serde_json::Value::as_u64)).collect();
    // on the emergency provider the model sees the emergency context only: what came before its latest mark is not held
    let from = context_start(entries, emergency);
    let mut chain = Chain { texts: base, ..Chain::default() };
    for e in &entries[from..] {
        let kept = e.get("kept").and_then(serde_json::Value::as_bool) == Some(true);
        if e.kind() != KIND_USER || kept || e.seq().is_some_and(|s| withdrawn.contains(&s)) {
            continue;
        }
        for f in e.instructions() {
            if !f.diff {
                chain.diffs.remove(&f.id);
                chain.texts.insert(f.id, f.text);
                continue;
            }
            let applied = chain.texts.get(&f.id).and_then(|held| instructions_diff::apply_diff(held, &f.text, f.from.as_deref().unwrap_or_default(), f.to.as_deref().unwrap_or_default()));
            match applied {
                Some(text) => {
                    *chain.diffs.entry(f.id.clone()).or_insert(0) += 1;
                    chain.texts.insert(f.id, text);
                }
                None => {
                    chain.texts.remove(&f.id);
                    chain.diffs.remove(&f.id);
                    chain.broken.push(f.id);
                }
            }
        }
    }
    chain
}

/// when a changed file goes whole and when as a diff (081940; the config's `instructions-diff-cap` and `-max-ratio`)
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DiffRule {
    /// a whole copy once a key has had this many diffs since its last whole one; 0 sends no diffs
    pub cap: usize,
    /// a whole copy when the diff is longer than this share of the new text
    pub max_ratio: f64,
}

/// whether a piece is a rule's own text: small and rare, with no file to diff
fn is_rule(p: &Instructions) -> bool {
    p.path.contains("/rules/") || p.path.contains("/rules.local/")
}

/// `files` (what `plan` chose) as they go: a changed file as a diff against what the conversation holds when all the
/// conditions for one are met, else whole. Each file with why it went whole (None: it went as a diff)
pub fn choose(files: Vec<Instructions>, texts: &HashMap<String, String>, diffs: &HashMap<String, usize>, can_diff: bool, rule: DiffRule) -> Vec<(Instructions, Option<&'static str>)> {
    files.into_iter().map(|p| {
        let Some(old) = texts.get(&p.id) else { return (p.clone(), Some("no-copy")) };
        // a whole copy of a file that changed names its changed sections too (002013); a list, a removal or what follows one has none
        let whole = |why| {
            let changed = match why {
                "removal" | "after-removal" | "list" => Vec::new(),
                _ => instructions_diff::changed_sections(old, &p.text),
            };
            (Instructions { changed, ..p.clone() }, Some(why))
        };
        if !can_diff {
            return whole("core-reads-no-diff");
        }
        if p.text == REMOVED {
            return whole("removal");
        }
        if old == REMOVED {
            return whole("after-removal");
        }
        if p.level == "all" {
            return whole("list");
        }
        if is_rule(&p) {
            return whole("rule");
        }
        if diffs.get(&p.id).copied().unwrap_or(0) >= rule.cap {
            return whole("cap");
        }
        let diff = instructions_diff::make_diff(old, &p.text);
        if diff.is_empty() || diff.len() as f64 > rule.max_ratio * p.text.len() as f64 {
            return whole("big-change");
        }
        let (from, to) = (instructions_diff::text_hash(old), instructions_diff::text_hash(&p.text));
        // the names are all of them: the block's writer (mitp) caps and escapes them (002013)
        let changed = instructions_diff::changed_sections(old, &p.text);
        (Instructions { text: diff, diff: true, from: Some(from), to: Some(to), changed, ..p }, None)
    }).collect()
}

/// what a turn carries: the pieces `now` against what the conversation `held`. The whole set when it holds none
pub fn plan(now: &[Instructions], held: &HashMap<String, String>) -> Vec<Instructions> {
    if held.is_empty() {
        return now.to_vec();
    }
    let mut out: Vec<Instructions> = now.iter().filter(|p| held.get(&p.id).is_none_or(|t| sha256_hex(t) != sha256_hex(&p.text))).cloned().collect();
    let mut gone: Vec<(&String, &String)> = held.iter().filter(|(id, text)| text.as_str() != REMOVED && !now.iter().any(|p| &p.id == *id)).collect();
    gone.sort();
    for (id, _) in gone {
        // the removed file's level and path are as its last copy had them
        let (level, path) = last_place(id);
        out.push(Instructions { id: id.clone(), level, path, text: REMOVED.into(), ..Default::default() });
    }
    out
}

/// fresh: the record holds only what opens a conversation, so the first call's input is the prompt frame alone
/// (the opening notice adds a few tokens to the frame's roughly 11,000)
/// - neutral: the human's lines, the `session` entry, opening notices (a worktree agent's) and a clear
///   (a compaction whose summary is the clear note)
/// - not fresh: a real compaction, an emergency clear (its own entry kind), and any assistant, tool,
///   approval, shell or retract entry
fn opens_conversation(entries: &[Entry]) -> bool {
    entries.iter().all(|e| match e.kind() {
        KIND_USER | KIND_SESSION | KIND_NOTICE => true,
        KIND_COMPACTION => e.str_field("summary").starts_with(super::cold::CLEAR_NOTE_START),
        _ => false,
    })
}

/// the level and path an id's last copy had, from the record
fn last_place(id: &str) -> (String, String) {
    let entries = record::entries();
    entries.iter().rev().filter(|e| e.kind() == KIND_USER).flat_map(|e| e.instructions()).find(|f| f.id == id).map(|f| (f.level, f.path)).unwrap_or_else(|| ("all".into(), id.into()))
}

/// the estimate for a count of characters: 3.2 to a token, rounded up (no tokenizer is at hand)
pub fn tokens_of(chars: usize) -> usize {
    (chars * 5).div_ceil(16)
}

/// the estimated tokens of what every request opens with: the stable prompt, the instruction pieces, the core tools and the
/// deferred catalogue, as the `prompt-components` line's `total` sums them, plus what the core adds beyond them
/// (`context_size::overhead`); no side effect: nothing is marked sent and nothing is logged. A core that reads no blocks has
/// the files folded into its prompt. 0 when the config is not loaded (175628)
pub fn starting_estimate() -> i64 {
    scaled(sum_tokens()) + super::context_size::overhead()
}

/// what the characters-per-token guess reads low by: the sum is multiplied by this (settled in 081659's design; the
/// `context-estimate` log line rechecks it against the first real call)
pub const ESTIMATE_RATIO: f64 = 1.29;

/// the sum scaled by `ESTIMATE_RATIO`, rounded
fn scaled(sum: i64) -> i64 {
    (sum as f64 * ESTIMATE_RATIO).round() as i64
}

/// the sum of tokens before the ratio and the core's additions; 0 when the config is not loaded
fn sum_tokens() -> i64 {
    if !config::is_loaded() {
        return 0;
    }
    let list = crate::tools::dispatch::model_tools();
    let (_, core_chars, _, catalogue_chars) = crate::tool_budget::measure(&list);
    let base = &config::cfg().system_prompt;
    let (system, files) = if reads_blocks() {
        let (stable, pieces) = pieces_now(base);
        (tokens_of(stable.chars().count()), pieces.iter().map(|p| tokens_of(p.text.chars().count())).sum::<usize>())
    } else {
        (tokens_of(folded(rules::build_system_prompt(base)).chars().count()), 0)
    };
    opening_total(system, files, tokens_of(core_chars), tokens_of(catalogue_chars)) as i64
}

/// what every request opens with, in tokens: the one sum, for the `prompt-components` line's `total` and the estimate
fn opening_total(system: usize, files: usize, core_tools: usize, catalogue: usize) -> usize {
    system + files + core_tools + catalogue
}

/// the fields of the `prompt-components` line, logged when the whole set of instructions is sent: the estimated tokens
/// of the stable system prompt, of each piece (`parts`, largest first), of the tools (`tools` is `tool_budget::measure`'s
/// core count and characters, then its deferred count and catalogue characters) and the total (075649)
///
/// each part has `hash` (`instructions_diff::text_hash` of its text, as a diff block's `from` and `to` have it) and, when the
/// recipe has `@cache-point` lines, `group` (1, 2, 3: the pieces up to the first marked one are group 1, and so on);
/// `cache_points` then holds the summed tokens up to and including each marked piece; `system_hash` and `tools_core.hash`
/// are the same hash of the stable prompt and of the core tool definitions as sent (`tools_hash`, 233631)
fn component_fields(stable: &str, pieces: &[Instructions], tools: (usize, usize, usize, usize), core_parts: &[(String, usize)], tools_hash: &str) -> serde_json::Value {
    let (core, core_chars, deferred, catalogue_chars) = tools;
    let marked = pieces.iter().any(|p| p.cache_point);
    let (mut group, mut running) = (1, 0);
    let mut cache_points: Vec<usize> = Vec::new();
    // (id, tokens, hash, group) in the recipe's order
    let mut parts: Vec<(&str, usize, String, usize)> = Vec::new();
    for p in pieces {
        let tokens = tokens_of(p.text.chars().count());
        parts.push((p.id.as_str(), tokens, instructions_diff::text_hash(&p.text), group));
        running += tokens;
        if p.cache_point {
            cache_points.push(running);
            group += 1;
        }
    }
    parts.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    let (system, core_tokens, catalogue_tokens) = (tokens_of(stable.chars().count()), tokens_of(core_chars), tokens_of(catalogue_chars));
    let files: usize = parts.iter().map(|p| p.1).sum();
    let part = |(id, tokens, hash, group): &(&str, usize, String, usize)| {
        let mut part = json!({"id": id, "tokens": tokens, "hash": hash});
        if marked {
            part["group"] = json!(group);
        }
        part
    };
    let mut fields = json!({
        "chars_per_token": 3.2,
        "system": system,
        "system_hash": instructions_diff::text_hash(stable),
        "files": files,
        "parts": parts.iter().map(part).collect::<Vec<_>>(),
        "tools_core": {"count": core, "tokens": core_tokens, "hash": tools_hash, "parts": core_parts.iter().map(|(n, c)| json!({"id": n, "tokens": tokens_of(*c)})).collect::<Vec<_>>()},
        "tools_deferred": {"count": deferred, "tokens": catalogue_tokens},
        "total": opening_total(system, files, core_tokens, catalogue_tokens),
    });
    if marked {
        fields["cache_points"] = json!(cache_points);
    }
    fields
}

/// the files the next turn's context carries (see the module's text), with the log line
pub fn for_turn() -> Vec<Instructions> {
    if !config::is_loaded() || !reads_blocks() {
        return Vec::new(); // a core that reads no blocks has the files in its prompt
    }
    let (stable, now) = pieces_now(&config::cfg().system_prompt);
    let entries = record::entries();
    let chain = chain_with(&entries, record::on_emergency_provider(), RESENT.lock().expect("resent lock").as_ref());
    let held = &chain.texts;
    // only a key still missing after the replay: a later whole copy has repaired the rest, and they are not logged again
    for id in chain.broken.iter().filter(|id| !held.contains_key(*id)) {
        sessionlog::log("instructions-chain-broken", json!({"id": id, "why": "a saved diff did not apply to the text held: the key is sent whole"}));
    }
    let cfg = &config::cfg().conversation;
    let rule = DiffRule { cap: cfg.instructions_diff_cap, max_ratio: cfg.instructions_diff_max_ratio };
    let chosen = choose(plan(&now, held), held, &chain.diffs, reads_diffs(), rule);
    let fresh = opens_conversation(&entries);
    // only the whole set that opens a conversation carries the cache-point marks: a diff, or the full set after a compaction,
    // keeps today's layout (002700)
    let marks = held.is_empty() && fresh;
    let files = with_marks(chosen.iter().map(|(f, _)| f.clone()).collect(), marks);
    if !files.is_empty() {
        notice_files(&files, held.is_empty());
    }
    if held.is_empty() && !now.is_empty() {
        // the whole set goes out: say what each part of the fixed prompt costs (075649)
        let list = crate::tools::dispatch::model_tools();
        let fields = component_fields(&stable, &now, crate::tool_budget::measure(&list), &crate::tool_budget::core_sizes(&list), &crate::tool_budget::core_hash(&list));
        // the first model call's reported input is compared with this total: the `prompt-frame` line (161914)
        // the difference with the first call's input is the frame alone when `fresh`
        super::prompt_frame::note_estimate(fields["total"].as_i64().unwrap_or(0), fresh);
        sessionlog::log_at(sessionlog::Level::Info, "prompt-components", fields);
    }
    for (f, why) in &chosen {
        sessionlog::log("instructions-sent", json!({"id": f.id, "form": if f.diff { "diff" } else { "whole" }, "bytes": f.text.len(), "why_whole": why, "changed": f.changed}));
    }
    // one info line every turn, a quiet one too: its zeros show that nothing was sent (052121)
    sessionlog::log_at(sessionlog::Level::Info, "instructions-dump", dump_fields(&now, &files, held.is_empty()));
    files
}

/// `files` with their cache-point marks kept only when `marks` (the whole set that opens a conversation); a diff, or the
/// full set after a compaction, goes out unmarked, in today's layout
fn with_marks(files: Vec<Instructions>, marks: bool) -> Vec<Instructions> {
    files.into_iter().map(|f| Instructions { cache_point: f.cache_point && marks, ..f }).collect()
}

/// the fields of a turn's `instructions-dump` line: what was `sent` of the pieces `now`, and how many pieces and bytes were left out as unchanged
fn dump_fields(now: &[Instructions], sent: &[Instructions], nothing_held: bool) -> serde_json::Value {
    let bytes: usize = sent.iter().map(|f| f.text.len()).sum();
    let left: Vec<&Instructions> = now.iter().filter(|p| !sent.iter().any(|s| s.id == p.id)).collect();
    let mode = match (sent.is_empty(), nothing_held) {
        (true, _) => "none",
        (false, true) => "whole",
        (false, false) => "changed",
    };
    let mut fields = json!({"mode": mode, "sent": sent.len(), "bytes": bytes, "held": left.len(), "held_bytes": left.iter().map(|f| f.text.len()).sum::<usize>()});
    if !sent.is_empty() {
        fields["files"] = json!(sent.iter().map(|f| f.id.as_str()).collect::<Vec<_>>());
    }
    fields
}

/// an edit reaches every live agent at its next turn: say which files, as the startup line does for an edit between starts
/// (the first dump of a conversation is no edit)
fn notice_files(files: &[Instructions], first: bool) {
    let mut names: Vec<String> = files.iter().filter(|f| f.level != "all").map(|f| match f.text == REMOVED {
        true => format!("{} (removed)", f.path),
        false => f.path.clone(),
    }).collect();
    if first || names.is_empty() {
        return;
    }
    names.sort();
    // the audit log keeps what the notice said: an edit that reached the agent's next turn
    let mut fields = serde_json::Map::new();
    fields.insert("event".into(), json!("instructions-changed"));
    fields.insert("files".into(), json!(names));
    microharness_events::audit::write("config", fields);
    let text = format!("[instruction and memory files changed since the last turn: {}; every agent reads them in its next turn, so check the edit is one you expect]", names.join(", "));
    events::emit(Event::Notice { text, voice: Voice::Harness, blank_after: false, separate: true, severity: Severity::Warning });
}

/// a compaction came in the middle of the turn
pub fn compacted_mid_turn() {
    RESEND.store(true, Ordering::SeqCst);
}

/// drop a waiting re-send: a turn starts or ends (the next turn dumps the whole set then)
pub fn clear() {
    RESEND.store(false, Ordering::SeqCst);
    *CARRIER.lock().expect("carrier lock") = None;
}

/// `result` with the whole set after it, when a compaction in this turn asked for it: under a line the stable prompt names,
/// written by the harness after the result was escaped, so the escape never touches it
///
/// `not_carried` says why this result can't carry it (`error`, `attachment`): the set then keeps waiting for the next one
pub fn attach_resend(result: String, tool: &str, call_id: &str, not_carried: Option<&str>) -> String {
    if !RESEND.load(Ordering::SeqCst) || !config::is_loaded() {
        return result;
    }
    if let Some(why) = not_carried {
        sessionlog::log_at(sessionlog::Level::Info, "instructions-resend-held", json!({"tool": tool, "why": why}));
        return result;
    }
    if !RESEND.swap(false, Ordering::SeqCst) {
        return result; // a call beside this one took it
    }
    let (_, now) = pieces_now(&config::cfg().system_prompt);
    *RESENT.lock().expect("resent lock") = Some((segment_of(&record::entries(), record::on_emergency_provider()), now.iter().map(|f| (f.id.clone(), f.text.clone())).collect()));
    sessionlog::log_at(sessionlog::Level::Info, "instructions-dump", json!({"mode": "re-sent", "files": now.iter().map(|f| f.id.as_str()).collect::<Vec<_>>(), "bytes": now.iter().map(|f| f.text.len()).sum::<usize>()}));
    let out = format!("{result}\n\n{RESEND_LINE}\n{}", context::instructions_blocks(&now));
    *CARRIER.lock().expect("carrier lock") = Some((call_id.to_string(), tool.to_string(), out.chars().count()));
    out
}

/// a `tool_result` entry the core filed: when it is the carrier's and the model's copy lacks the re-sent line, the set was
/// lost (Claude Code cut the result): log it and hold nothing, so the next turn sends the whole set
pub fn on_tool_result(entry: &Entry) {
    let Some(call) = entry.0.get("call_id").and_then(serde_json::Value::as_str) else { return };
    let mut carrier = CARRIER.lock().expect("carrier lock");
    if carrier.as_ref().is_none_or(|(id, _, _)| id != call) {
        return;
    }
    let (_, tool, sent) = carrier.take().expect("checked above");
    if serde_json::to_string(&entry.0).is_ok_and(|text| text.contains(RESEND_LINE)) {
        return;
    }
    *RESENT.lock().expect("resent lock") = None;
    sessionlog::log_at(sessionlog::Level::Warning, "instructions-resend-lost", json!({"tool": tool, "call_id": call, "chars": sent}));
}

/// a tool result with its `<instructions` tags escaped, so a page, a mail or a command's output cannot forge a block;
/// `read-file` is exempt (the user, 2026-12-06 23:21: only the prompt's words guard a block in a file)
pub fn escape_result<'a>(tool: &str, text: &'a str) -> Cow<'a, str> {
    match matches!(tool, "read-file" | "mcp__mica__read-file") {
        true => Cow::Borrowed(text),
        false => context::escape_instructions_tags(text),
    }
}

#[cfg(test)]
mod tests;
