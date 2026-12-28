//! `meta.json`: what a conversation keeps besides its record --- the provider `/provider` pinned (the core follows it) and the model
//! `/model` pinned (a model of that provider; absent: its default), when a session last worked on it
//! (`last-active`), when a human last spoke to it (`last-human`), and its working directory (`cwd`, `microprotocol_util::workdir`'s
//! form; absent reads as the root), and, for a file conversation, what it is
//! `about` (fx-microprotocol's docs/file-sessions.md; absent: a folder one),
//! and its `name` as the human typed it (`/rename-agent`, `--scratch NAME`):
//! the folder's name is its slug, this keeps the capitals and punctuation.
//! `Meta::read` treats a file whose format does not read as empty: the provider
//! falls back as for a conversation without one, and the pin is gone;
//! `Meta::load` says which it was (missing, or won't read). A key this
//! build doesn't know is kept as it is: the macro harness writes the file
//! too (an `about` while MICA sleeps), and either rewrites it whole.

use std::io;
use std::path::Path;

use serde_json::{json, Map, Value};

/// inside a conversation dir
pub const META_FILE: &str = "meta.json";
pub const FORMAT: &str = "mica-conversation-meta";
/// the version written and read
pub const VERSION: u64 = 2;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Meta {
    pub provider: Option<String>,
    /// the model pinned: a model of the provider, by name, or a raw id
    pub model: Option<String>,
    /// the tier pinned (docs/model-tiers.md): a name each provider maps to one of its models; absent means no tier pin
    /// (the config's `[inference] tier` applies)
    pub tier: Option<String>,
    /// RFC 3339 with the local offset, to the second
    pub last_active: Option<String>,
    /// RFC 3339 with the local offset, to the second: when a turn last began from a human's prompt (never mail,
    /// an agent's task or a note of the harness's); absent for one a human never spoke to, or from an older MICA
    pub last_human: Option<String>,
    /// the working directory as stored; read it through `workdir::or_root`
    pub cwd: Option<String>,
    /// what a file conversation is about (`file_session::About`'s JSON);
    /// None for a folder conversation
    pub about: Option<Value>,
    /// the conversation's name as typed (its folder's name is the slug)
    pub name: Option<String>,
    /// every other key, kept as it was read
    pub other: Map<String, Value>,
}

/// the keys `Meta` reads into its own fields
const KNOWN: [&str; 10] = ["format", "version", "provider", "model", TIER_KEY, "last-active", LAST_HUMAN_KEY,
                          microprotocol_util::workdir::META_KEY, microprotocol::file_session::META_KEY, NAME_KEY];

/// the key of the tier pin
pub const TIER_KEY: &str = "tier";

/// the key that says the old shorthand pin was turned into a tier pin (a bool, written only when true), so a later
/// `/provider claude-code-opus` by hand is never undone
pub const PIN_MIGRATED_KEY: &str = "pin-migrated";

/// the key that says the tier pin is in the names that follow the rename of the tiers (`small` to `medium`, `tiny` to
/// `small`; a bool, written only when true): an agent without it holds an old name, which is moved once
pub const TIER_RENAMED_KEY: &str = "tier-renamed";

/// the key of when a human last spoke to the conversation
pub const LAST_HUMAN_KEY: &str = "last-human";

/// the key of the conversation's name as typed
pub const NAME_KEY: &str = "name";

/// who started the conversation, as `CODE/STAMP` (or the human's marker): an agent started by another (agent-starting)
pub const STARTER_KEY: &str = "starter";
/// the role the starter gave it (`coding`, `design`, `review`, `other`)
pub const ROLE_KEY: &str = "role";
/// when it was started (RFC 3339 with the local offset)
pub const STARTED_KEY: &str = "started";

/// the agent's home from before the packages (`/home`): read only by the migration, which makes it the folder the
/// agent's package goes to; never written, and ignored on read (an agent's home is where its package is)
pub const HOME_KEY: &str = "home";

/// a copy of the agent's stamp, so a package that lost its `agent.json` is still known (`docs/agent-packages.md`)
pub const STAMP_KEY: &str = "stamp";

/// the microspace root the agent last ran in, an absolute path: when it differs from the root now, the resume note
/// says the agent has moved
pub const ROOT_KEY: &str = "root";

/// a note for the agent's next start or resume (a package placed other than asked for, and why): said once, then removed
pub const RESUME_NOTE_KEY: &str = "resume-note";

/// a file agent's view (`editor` or `viewer`)
pub const KIND_KEY: &str = "kind";

/// a file agent's file identity, kept here and not in the committed `agent.json`
pub const FILE_ID_KEY: &str = "file_id";

/// whether the agent is starred (a bool): starred agents list first in their group in a front end's navigation column. Kept
/// among the other keys, written only when true (`/star`, `/unstar`)
pub const STARRED_KEY: &str = "starred";

/// whether the agent stays awake (a bool): while set, a front end's `pause` and blank Enters don't make it `away` (asleep). Kept
/// among the other keys, written only when true (`/stay-awake`, `/allow-sleep`)
pub const STAY_AWAKE_KEY: &str = "stay-awake";

/// the emergency provider's override (`microprotocol::emergency_provider::Override`), an object kept among the other keys while the
/// agent is switched, and absent otherwise (docs/emergency-provider.md)
pub const EMERGENCY_KEY: &str = "emergency";

/// the agent ended itself (`microprotocol::packages::Ended`, `{"at","reason"}`): `end-agent` writes it, and a start, a resume or a
/// turn clears it (docs/tools-design.md, `end-agent`)
pub const ENDED_KEY: &str = "ended";

/// the agent was archived (`microprotocol::packages::Archived`, `{"at","by"}`), in its moved package: `--archive-agent` writes
/// it, and a start, a resume or a turn clears it
pub const ARCHIVED_KEY: &str = "archived";

/// why a conversation's meta.json won't read (it exists, but is no use as it is)
#[derive(Debug)]
pub enum MetaError {
    /// the file can't be read: permissions, not UTF-8, ...
    Io(io::Error),
    /// the text is not a JSON object
    NotAnObject,
    /// another `format`, or a `version` this build doesn't read
    NotThisFormat,
}

impl std::fmt::Display for MetaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MetaError::Io(e) => write!(f, "{META_FILE} can't be read: {e}"),
            MetaError::NotAnObject => write!(f, "{META_FILE} is not a JSON object"),
            MetaError::NotThisFormat => write!(f, "{META_FILE} is not format {FORMAT:?} version {VERSION}"),
        }
    }
}

impl std::error::Error for MetaError {}

impl Meta {
    /// a string kept among the other keys (`starter`, `role`, `started`); the macro harness reads them too
    pub fn extra(&self, key: &str) -> Option<&str> {
        self.other.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
    }

    /// the agent is starred: `starred` is `true` in the file (anything else, or no key, is not starred)
    pub fn starred(&self) -> bool {
        self.other.get(STARRED_KEY).and_then(Value::as_bool).unwrap_or(false)
    }

    /// star or unstar: a star is `"starred": true`, and an unstarred agent has no key
    pub fn set_starred(&mut self, starred: bool) {
        if starred {
            self.other.insert(STARRED_KEY.into(), json!(true));
        } else {
            self.other.remove(STARRED_KEY);
        }
    }

    /// the agent stays awake: `stay-awake` is `true` in the file (anything else, or no key, is not)
    pub fn stay_awake(&self) -> bool {
        self.other.get(STAY_AWAKE_KEY).and_then(Value::as_bool).unwrap_or(false)
    }

    /// stay awake or allow sleep: `"stay-awake": true`, and an agent that may sleep has no key (never `false`)
    pub fn set_stay_awake(&mut self, on: bool) {
        if on {
            self.other.insert(STAY_AWAKE_KEY.into(), json!(true));
        } else {
            self.other.remove(STAY_AWAKE_KEY);
        }
    }

    /// the emergency override: Some while the agent is switched to the emergency provider; an `emergency` that does not read as an
    /// override with a provider name is none
    pub fn emergency(&self) -> Option<microprotocol::emergency_provider::Override> {
        let o: microprotocol::emergency_provider::Override = serde_json::from_value(self.other.get(EMERGENCY_KEY)?.clone()).ok()?;
        (!o.provider.is_empty()).then_some(o)
    }

    /// switch (Some) or end the switch (None): the pins and the rest of the file are untouched, which is what "back" returns to
    pub fn set_emergency(&mut self, over: Option<&microprotocol::emergency_provider::Override>) {
        match over.and_then(|o| serde_json::to_value(o).ok()) {
            Some(v) => {
                self.other.insert(EMERGENCY_KEY.into(), v);
            }
            None => {
                self.other.remove(EMERGENCY_KEY);
            }
        }
    }

    /// the `ended` mark; one that doesn't read as `{"at":...}` is none
    pub fn ended(&self) -> Option<microprotocol::packages::Ended> {
        serde_json::from_value(self.other.get(ENDED_KEY)?.clone()).ok()
    }

    /// mark the agent ended (Some), or clear the mark (None)
    pub fn set_ended(&mut self, ended: Option<&microprotocol::packages::Ended>) {
        self.set_object(ENDED_KEY, ended.and_then(|e| serde_json::to_value(e).ok()));
    }

    /// the `archived` mark; one that doesn't read as `{"at":...}` is none
    pub fn archived(&self) -> Option<microprotocol::packages::Archived> {
        serde_json::from_value(self.other.get(ARCHIVED_KEY)?.clone()).ok()
    }

    /// mark the agent archived (Some), or clear the mark (None)
    pub fn set_archived(&mut self, archived: Option<&microprotocol::packages::Archived>) {
        self.set_object(ARCHIVED_KEY, archived.and_then(|a| serde_json::to_value(a).ok()));
    }

    /// the agent is at work again: no `ended` and no `archived` mark, whatever they held
    pub fn clear_done_marks(&mut self) {
        self.other.remove(ENDED_KEY);
        self.other.remove(ARCHIVED_KEY);
    }

    fn set_object(&mut self, key: &str, value: Option<Value>) {
        match value {
            Some(v) => {
                self.other.insert(key.into(), v);
            }
            None => {
                self.other.remove(key);
            }
        }
    }

    /// the home an agent had before the packages, as stored (`home`): the migration's; a value that is not a string
    /// (or is empty) reads as absent
    pub fn old_home(&self) -> Option<&str> {
        self.extra(HOME_KEY)
    }

    /// the microspace root the agent last ran in (`root`)
    pub fn root(&self) -> Option<&str> {
        self.extra(ROOT_KEY)
    }

    /// the copy of the agent's stamp (`stamp`)
    pub fn stamp(&self) -> Option<&str> {
        self.extra(STAMP_KEY)
    }

    /// the old pin was already looked at for a tier pin (`pin-migrated` is `true`; anything else is not yet)
    pub fn pin_migrated(&self) -> bool {
        self.other.get(PIN_MIGRATED_KEY).and_then(Value::as_bool).unwrap_or(false)
    }

    /// mark the pin migrated: `true` is written, and `false` is never (it is the absence of the key)
    pub fn set_pin_migrated(&mut self) {
        self.other.insert(PIN_MIGRATED_KEY.into(), json!(true));
    }

    /// the tier pin was already looked at for the rename of the tiers (`tier-renamed` is `true`; anything else is not yet)
    pub fn tier_renamed(&self) -> bool {
        self.other.get(TIER_RENAMED_KEY).and_then(Value::as_bool).unwrap_or(false)
    }

    /// mark the tier pin as in the new names: `true` is written, and `false` is never (it is the absence of the key)
    pub fn set_tier_renamed(&mut self) {
        self.other.insert(TIER_RENAMED_KEY.into(), json!(true));
    }

    /// keep a string among the other keys
    pub fn set_extra(&mut self, key: &str, value: &str) {
        self.other.insert(key.into(), json!(value));
    }

    /// the conversation's meta.json; empty when missing or not this format
    /// (see `load` to tell which)
    pub fn read(conversation: &Path) -> Self {
        Self::load(conversation).ok().flatten().unwrap_or_default()
    }

    /// the conversation's meta.json: `Ok(None)` when there is none, an error
    /// when there is one that won't read (`MetaError`), so a caller can refuse
    /// it rather than treat it as empty
    pub fn load(conversation: &Path) -> Result<Option<Self>, MetaError> {
        let text = match std::fs::read_to_string(conversation.join(META_FILE)) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(MetaError::Io(e)),
        };
        let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&text) else { return Err(MetaError::NotAnObject) };
        if map.get("format").and_then(Value::as_str) != Some(FORMAT)
            || !map.get("version").and_then(Value::as_u64).is_some_and(|v| v == VERSION) {
            return Err(MetaError::NotThisFormat);
        }
        let field = |key: &str| map.get(key).and_then(Value::as_str).map(str::to_string).filter(|s| !s.is_empty());
        let about = map.get(microprotocol::file_session::META_KEY).filter(|v| v.is_object()).cloned();
        let other = map.iter().filter(|(k, _)| !KNOWN.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect();
        Ok(Some(Self { provider: field("provider"), model: field("model"), tier: field(TIER_KEY), last_active: field("last-active"),
                       last_human: field(LAST_HUMAN_KEY), cwd: field(microprotocol_util::workdir::META_KEY), about, name: field(NAME_KEY), other }))
    }

    /// write it whole (temp file + rename); a caller that can live without it
    /// (a failed write costs the pin, never the session) ignores the error
    pub fn write(&self, conversation: &Path) -> io::Result<()> {
        let mut map = Map::new();
        map.insert("format".into(), json!(FORMAT));
        map.insert("version".into(), json!(VERSION));
        if let Some(provider) = &self.provider {
            map.insert("provider".into(), json!(provider));
        }
        if let Some(model) = &self.model {
            map.insert("model".into(), json!(model));
        }
        if let Some(tier) = &self.tier {
            map.insert(TIER_KEY.into(), json!(tier));
        }
        if let Some(last_active) = &self.last_active {
            map.insert("last-active".into(), json!(last_active));
        }
        if let Some(last_human) = &self.last_human {
            map.insert(LAST_HUMAN_KEY.into(), json!(last_human));
        }
        if let Some(cwd) = &self.cwd {
            map.insert(microprotocol_util::workdir::META_KEY.into(), json!(cwd));
        }
        if let Some(about) = &self.about {
            map.insert(microprotocol::file_session::META_KEY.into(), about.clone());
        }
        if let Some(name) = &self.name {
            map.insert(NAME_KEY.into(), json!(name));
        }
        map.extend(self.other.iter().map(|(k, v)| (k.clone(), v.clone())));
        let temp = conversation.join(format!(".{META_FILE}.tmp"));
        let text = format!("{}\n", Value::Object(map));
        // never makes the folder: a path a rename (or a delete) left behind would come back as an agent holding
        // only a meta.json; whoever makes an agent makes its folder first
        (if conversation.is_dir() { Ok(()) } else { Err(io::Error::from(io::ErrorKind::NotFound)) })
            .and_then(|_| std::fs::write(&temp, text))
            .and_then(|_| std::fs::rename(&temp, conversation.join(META_FILE)))
    }

    /// read (`read`: one that won't read is empty), change, write. One at a time in this process: shell
    /// calls overlap on worker threads, and two updates must not lose each other's change
    pub fn update(conversation: &Path, change: impl FnOnce(&mut Self)) -> io::Result<()> {
        static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        let mut meta = Self::read(conversation);
        change(&mut meta);
        meta.write(conversation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_omits_what_is_unset() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(Meta::read(dir.path()), Meta::default());
        Meta::update(dir.path(), |m| m.provider = Some("fake".into())).unwrap();
        assert_eq!(std::fs::read_to_string(dir.path().join(META_FILE)).unwrap(),
                   "{\"format\":\"mica-conversation-meta\",\"version\":2,\"provider\":\"fake\"}\n");
        Meta::update(dir.path(), |m| m.last_active = Some("2026-11-06T13:01:58+11:00".into())).unwrap();
        Meta::update(dir.path(), |m| m.cwd = Some("docs".into())).unwrap();
        assert_eq!(Meta::read(dir.path()), Meta { provider: Some("fake".into()),
                                                  last_active: Some("2026-11-06T13:01:58+11:00".into()),
                                                  cwd: Some("docs".into()), ..Meta::default() });
        assert_eq!(std::fs::read_to_string(dir.path().join(META_FILE)).unwrap(),
                   "{\"format\":\"mica-conversation-meta\",\"version\":2,\"provider\":\"fake\",\
                    \"last-active\":\"2026-11-06T13:01:58+11:00\",\"cwd\":\"docs\"}\n");
        Meta::update(dir.path(), |m| m.provider = None).unwrap();
        assert_eq!(Meta::read(dir.path()).provider, None);
    }

    #[test]
    fn the_emergency_override_round_trips_among_the_other_keys_and_clearing_removes_it() {
        use microprotocol::emergency_provider::Override;
        let dir = tempfile::tempdir().unwrap();
        Meta::update(dir.path(), |m| m.provider = Some("fake".into())).unwrap();
        assert!(Meta::read(dir.path()).emergency().is_none());
        let over = Override { provider: "fireworks".into(), since: "2026-11-28 20:55:27+08:00".into(), by: "alice".into(), limit: None };
        Meta::update(dir.path(), |m| m.set_emergency(Some(&over))).unwrap();
        let meta = Meta::read(dir.path());
        assert_eq!(meta.emergency(), Some(over));
        assert_eq!(meta.provider.as_deref(), Some("fake"), "the other keys stay");
        Meta::update(dir.path(), |m| m.set_emergency(None)).unwrap();
        assert!(Meta::read(dir.path()).emergency().is_none());
        assert!(!std::fs::read_to_string(dir.path().join(META_FILE)).unwrap().contains("emergency"));
    }

    #[test]
    fn a_star_is_a_true_bool_among_the_other_keys_and_unstarring_removes_the_key() {
        let dir = tempfile::tempdir().unwrap();
        Meta::update(dir.path(), |m| m.provider = Some("fake".into())).unwrap();
        assert!(!Meta::read(dir.path()).starred());
        Meta::update(dir.path(), |m| m.set_starred(true)).unwrap();
        assert!(Meta::read(dir.path()).starred());
        assert_eq!(std::fs::read_to_string(dir.path().join(META_FILE)).unwrap(),
                   "{\"format\":\"mica-conversation-meta\",\"version\":2,\"provider\":\"fake\",\"starred\":true}\n");
        // another write keeps it
        Meta::update(dir.path(), |m| m.last_active = Some("2026-11-26T08:00:00+08:00".into())).unwrap();
        assert!(Meta::read(dir.path()).starred());
        Meta::update(dir.path(), |m| m.set_starred(false)).unwrap();
        assert!(!Meta::read(dir.path()).starred());
        assert!(!std::fs::read_to_string(dir.path().join(META_FILE)).unwrap().contains("starred"));
        // only a true bool is a star
        for odd in ["false", "\"true\"", "1", "null"] {
            std::fs::write(dir.path().join(META_FILE),
                           format!("{{\"format\":\"mica-conversation-meta\",\"version\":2,\"starred\":{odd}}}")).unwrap();
            assert!(!Meta::read(dir.path()).starred(), "{odd}");
        }
    }

    #[test]
    fn stay_awake_is_a_true_bool_among_the_other_keys_and_allowing_sleep_removes_the_key() {
        let dir = tempfile::tempdir().unwrap();
        Meta::update(dir.path(), |m| m.provider = Some("fake".into())).unwrap();
        assert!(!Meta::read(dir.path()).stay_awake());
        Meta::update(dir.path(), |m| m.set_stay_awake(true)).unwrap();
        assert!(Meta::read(dir.path()).stay_awake());
        assert_eq!(std::fs::read_to_string(dir.path().join(META_FILE)).unwrap(),
                   "{\"format\":\"mica-conversation-meta\",\"version\":2,\"provider\":\"fake\",\"stay-awake\":true}\n");
        Meta::update(dir.path(), |m| m.last_active = Some("2026-11-26T08:00:00+08:00".into())).unwrap();
        assert!(Meta::read(dir.path()).stay_awake());
        Meta::update(dir.path(), |m| m.set_stay_awake(false)).unwrap();
        assert!(!Meta::read(dir.path()).stay_awake());
        assert!(!std::fs::read_to_string(dir.path().join(META_FILE)).unwrap().contains("stay-awake"));
        for odd in ["false", "\"true\"", "1", "null"] {
            std::fs::write(dir.path().join(META_FILE),
                           format!("{{\"format\":\"mica-conversation-meta\",\"version\":2,\"stay-awake\":{odd}}}")).unwrap();
            assert!(!Meta::read(dir.path()).stay_awake(), "{odd}");
        }
    }

    #[test]
    fn last_human_has_its_own_field_beside_last_active_and_is_left_out_when_unset() {
        let dir = tempfile::tempdir().unwrap();
        Meta::update(dir.path(), |m| m.last_active = Some("2026-11-06T13:01:58+11:00".into())).unwrap();
        assert_eq!(Meta::read(dir.path()).last_human, None);
        assert!(!std::fs::read_to_string(dir.path().join(META_FILE)).unwrap().contains("last-human"));
        Meta::update(dir.path(), |m| m.last_human = Some("2026-11-06T13:05:00+11:00".into())).unwrap();
        let meta = Meta::read(dir.path());
        assert_eq!(meta.last_human.as_deref(), Some("2026-11-06T13:05:00+11:00"));
        assert!(meta.other.is_empty(), "a key of its own, not one of the others");
        assert_eq!(std::fs::read_to_string(dir.path().join(META_FILE)).unwrap(),
                   "{\"format\":\"mica-conversation-meta\",\"version\":2,\"last-active\":\"2026-11-06T13:01:58+11:00\",\
                    \"last-human\":\"2026-11-06T13:05:00+11:00\"}\n");
        // a write by something that changes another field keeps it
        Meta::update(dir.path(), |m| m.provider = Some("fake".into())).unwrap();
        assert_eq!(Meta::read(dir.path()).last_human.as_deref(), Some("2026-11-06T13:05:00+11:00"));
    }

    #[test]
    fn the_model_pin_is_kept_beside_the_provider() {
        let dir = tempfile::tempdir().unwrap();
        Meta::update(dir.path(), |m| { m.provider = Some("fake".into()); m.model = Some("big".into()); }).unwrap();
        assert_eq!(std::fs::read_to_string(dir.path().join(META_FILE)).unwrap(),
                   "{\"format\":\"mica-conversation-meta\",\"version\":2,\"provider\":\"fake\",\"model\":\"big\"}\n");
        assert_eq!(Meta::read(dir.path()).model.as_deref(), Some("big"));
        assert!(Meta::read(dir.path()).other.is_empty());
        Meta::update(dir.path(), |m| m.model = None).unwrap();
        assert_eq!(Meta::read(dir.path()).model, None);
    }

    #[test]
    fn the_tier_rename_mark_is_kept_among_the_other_keys_and_only_a_true_bool_marks_it() {
        let dir = tempfile::tempdir().unwrap();
        Meta::update(dir.path(), |m| m.tier = Some("medium".into())).unwrap();
        assert!(!Meta::read(dir.path()).tier_renamed());
        Meta::update(dir.path(), |m| m.set_tier_renamed()).unwrap();
        let meta = Meta::read(dir.path());
        assert!(meta.tier_renamed());
        assert!(!meta.pin_migrated());
        assert_eq!(meta.tier.as_deref(), Some("medium"));
        assert_eq!(std::fs::read_to_string(dir.path().join(META_FILE)).unwrap(),
                   "{\"format\":\"mica-conversation-meta\",\"version\":2,\"tier\":\"medium\",\"tier-renamed\":true}\n");
        for odd in ["false", "\"true\"", "1"] {
            std::fs::write(dir.path().join(META_FILE),
                           format!("{{\"format\":\"mica-conversation-meta\",\"version\":2,\"tier-renamed\":{odd}}}")).unwrap();
            assert!(!Meta::read(dir.path()).tier_renamed(), "{odd}");
        }
    }

    #[test]
    fn the_tier_pin_is_kept_beside_the_provider_and_the_migration_mark_among_the_other_keys() {
        let dir = tempfile::tempdir().unwrap();
        Meta::update(dir.path(), |m| m.tier = Some("large".into())).unwrap();
        assert_eq!(std::fs::read_to_string(dir.path().join(META_FILE)).unwrap(),
                   "{\"format\":\"mica-conversation-meta\",\"version\":2,\"tier\":\"large\"}\n");
        assert!(!Meta::read(dir.path()).pin_migrated());
        Meta::update(dir.path(), |m| m.set_pin_migrated()).unwrap();
        let meta = Meta::read(dir.path());
        assert!(meta.pin_migrated());
        assert_eq!(meta.tier.as_deref(), Some("large"));
        assert_eq!(std::fs::read_to_string(dir.path().join(META_FILE)).unwrap(),
                   "{\"format\":\"mica-conversation-meta\",\"version\":2,\"tier\":\"large\",\"pin-migrated\":true}\n");
        // only a true bool marks it
        for odd in ["false", "\"true\"", "1"] {
            std::fs::write(dir.path().join(META_FILE),
                           format!("{{\"format\":\"mica-conversation-meta\",\"version\":2,\"pin-migrated\":{odd}}}")).unwrap();
            assert!(!Meta::read(dir.path()).pin_migrated(), "{odd}");
        }
        Meta::update(dir.path(), |m| m.tier = None).unwrap();
        assert_eq!(Meta::read(dir.path()).tier, None);
    }

    #[test]
    fn an_old_home_is_read_and_kept_but_never_written() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(META_FILE), "{\"format\":\"mica-conversation-meta\",\"version\":2,\"home\":\"tools/fx-x\"}").unwrap();
        assert_eq!(Meta::read(dir.path()).old_home(), Some("tools/fx-x"));
        // another write keeps it
        Meta::update(dir.path(), |m| m.cwd = Some("docs".into())).unwrap();
        assert_eq!(Meta::read(dir.path()).old_home(), Some("tools/fx-x"));
        // a value that is no string reads as none
        Meta::update(dir.path(), |m| {
            m.other.insert(HOME_KEY.into(), json!(7));
        })
        .unwrap();
        assert_eq!(Meta::read(dir.path()).old_home(), None);
    }

    #[test]
    fn the_stamp_and_root_are_kept_as_other_keys() {
        let dir = tempfile::tempdir().unwrap();
        Meta::update(dir.path(), |m| {
            m.set_extra(STAMP_KEY, "2026-11-28-120000+1100");
            m.set_extra(ROOT_KEY, "/a/b");
        })
        .unwrap();
        let meta = Meta::read(dir.path());
        assert_eq!((meta.stamp(), meta.root()), (Some("2026-11-28-120000+1100"), Some("/a/b")));
    }

    #[test]
    fn the_starter_role_and_start_time_are_kept_as_other_keys() {
        let dir = tempfile::tempdir().unwrap();
        Meta::update(dir.path(), |m| {
            m.set_extra(STARTER_KEY, "arch/20261119-1");
            m.set_extra(ROLE_KEY, "review");
            m.set_extra(STARTED_KEY, "2026-11-20T09:00:00+11:00");
        }).unwrap();
        Meta::update(dir.path(), |m| m.provider = Some("fake".into())).unwrap();
        let meta = Meta::read(dir.path());
        assert_eq!(meta.extra(STARTER_KEY), Some("arch/20261119-1"));
        assert_eq!(meta.extra(ROLE_KEY), Some("review"));
        assert_eq!(meta.extra(STARTED_KEY), Some("2026-11-20T09:00:00+11:00"));
        assert_eq!(meta.extra("nothing"), None);
        assert_eq!(meta.provider.as_deref(), Some("fake"));
    }

    #[test]
    fn another_format_reads_as_empty() {
        let dir = tempfile::tempdir().unwrap();
        for text in ["{}", "{\"format\":\"mica-conversation-meta\",\"version\":3}",
                     "not json", "[]"] {
            std::fs::write(dir.path().join(META_FILE), text).unwrap();
            assert_eq!(Meta::read(dir.path()), Meta::default(), "{text}");
        }
    }

    #[test]
    fn load_tells_a_missing_meta_from_one_that_wont_read() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(Meta::load(dir.path()), Ok(None)), "missing");
        assert!(matches!(Meta::load(&dir.path().join("no-such-dir")), Ok(None)));
        Meta::update(dir.path(), |m| m.provider = Some("fake".into())).unwrap();
        assert_eq!(Meta::load(dir.path()).unwrap().unwrap().provider.as_deref(), Some("fake"));
        for text in ["not json", "[]"] {
            std::fs::write(dir.path().join(META_FILE), text).unwrap();
            assert!(matches!(Meta::load(dir.path()), Err(MetaError::NotAnObject)), "{text}");
        }
        for text in ["{}", "{\"format\":\"mica-conversation-meta\",\"version\":3}", "{\"format\":\"other\",\"version\":2}"] {
            std::fs::write(dir.path().join(META_FILE), text).unwrap();
            let error = Meta::load(dir.path()).unwrap_err();
            assert!(matches!(error, MetaError::NotThisFormat), "{text}");
            assert!(error.to_string().contains("mica-conversation-meta"), "{error}");
            assert_eq!(Meta::read(dir.path()), Meta::default(), "read still treats it as empty");
        }
        // a meta.json that is a directory can't be read: an io error
        let broken = tempfile::tempdir().unwrap();
        std::fs::create_dir(broken.path().join(META_FILE)).unwrap();
        let error = Meta::load(broken.path()).unwrap_err();
        assert!(matches!(error, MetaError::Io(_)) && error.to_string().contains("can't be read"), "{error}");
    }

    #[test]
    fn a_write_that_fails_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a-file");
        std::fs::write(&file, "").unwrap();
        // the conversation's path is a file: its dir can't be made
        assert!(Meta::default().write(&file).is_err());
        assert!(Meta::update(&file, |m| m.provider = Some("fake".into())).is_err());
        assert!(Meta::default().write(dir.path()).is_ok());
    }

    /// a rename while the core runs moves the folder: a late write must fail,
    /// not make the old name again
    #[test]
    fn a_write_to_a_folder_that_is_gone_fails_and_creates_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let gone = dir.path().join("2026-01-03-140509+0100-old");
        assert!(Meta::default().write(&gone).is_err());
        assert!(Meta::update(&gone, |m| m.provider = Some("fake".into())).is_err());
        assert!(!gone.exists());
    }

    #[test]
    fn only_version_2_reads() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(META_FILE), "{\"format\":\"mica-conversation-meta\",\"version\":1}").unwrap();
        assert_eq!(Meta::read(dir.path()), Meta::default());
        std::fs::write(dir.path().join(META_FILE), "{\"format\":\"mica-conversation-meta\",\"version\":2,\"later\":1}").unwrap();
        assert_eq!(Meta::read(dir.path()), Meta { other: Map::from_iter([("later".to_string(), json!(1))]), ..Meta::default() }, "an unknown key is kept");
    }

    #[test]
    fn about_round_trips_and_an_unknown_key_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(META_FILE), "{\"format\":\"mica-conversation-meta\",\"version\":2,\
            \"about\":{\"kind\":\"file\",\"path\":\"docs/notes.md\",\"file_id\":null},\"later\":[1,2]}").unwrap();
        let meta = Meta::read(dir.path());
        assert_eq!(meta.about, Some(json!({"kind": "file", "path": "docs/notes.md", "file_id": null})));
        assert_eq!(meta.other.get("later"), Some(&json!([1, 2])));
        Meta::update(dir.path(), |m| m.provider = Some("fake".into())).unwrap();
        let text = std::fs::read_to_string(dir.path().join(META_FILE)).unwrap();
        assert!(text.contains("\"about\":{") && text.contains("\"later\":[1,2]") && text.contains("\"provider\":\"fake\""), "{text}");
    }

    #[test]
    fn a_write_leaves_no_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let conv = dir.path().join("new");
        std::fs::create_dir(&conv).unwrap();
        Meta::update(&conv, |m| m.provider = Some("fake".into())).unwrap();
        assert_eq!(Meta::read(&conv).provider.as_deref(), Some("fake"));
        assert!(!conv.join(".meta.json.tmp").exists());
    }
}
