//! The microspace's index of file conversations, `agents/files.toml`: each
//! file's path (relative to the microspace root) to its conversation's stamp
//! (fx-microprotocol's docs/file-sessions.md). The harness keeps it; the
//! conversations' `about`s are the truth, and `rebuild` makes it again from
//! them.
//!
//! The file is shared with the macro harness (maha), which writes it; this
//! crate only reads it. Any writer of it must hold an exclusive `flock` on
//! the store's own directory (`agents/`) for the whole read-modify-write, and
//! write by a unique temp name then an atomic rename, so no writer on another
//! thread or harness loses an entry.
//!
//! This is mitp's `FilesIndex`, moved here: the store crate is its home, and
//! mitp drops its copy.

use std::collections::BTreeMap;
use std::path::Path;

use microprotocol_util::clock::parse_stamp;
use microprotocol::file_session::About;
use serde_json::Value;

use crate::meta::META_FILE;
use crate::store::{iso_epoch, Store};

/// the index's file name, in the microspace's `agents/` directory
pub const INDEX_FILE: &str = "files.toml";

/// the index's `format`
pub const INDEX_FORMAT: &str = "mica-file-conversations";

/// the index's `version`
pub const INDEX_VERSION: i64 = 1;

/// the index: file path to conversation stamp
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FilesIndex {
    pub files: BTreeMap<String, String>,
}

impl FilesIndex {
    /// the index's text, header first
    pub fn render(&self) -> String {
        let mut files = toml::Table::new();
        for (path, stamp) in &self.files {
            files.insert(path.clone(), toml::Value::String(stamp.clone()));
        }
        let mut table = toml::Table::new();
        table.insert("format".into(), toml::Value::String(INDEX_FORMAT.into()));
        table.insert("version".into(), toml::Value::Integer(INDEX_VERSION));
        table.insert("files".into(), toml::Value::Table(files));
        toml::to_string(&table).expect("strings always render")
    }

    /// an index's text; an error for another format, a newer version, or
    /// TOML that won't read (the caller rebuilds)
    pub fn parse(text: &str) -> Result<FilesIndex, String> {
        let fail = |what: String| format!("{INDEX_FILE}: {what}");
        let table: toml::Table = text.parse().map_err(|e| fail(format!("{e}")))?;
        let format = table.get("format").and_then(toml::Value::as_str).ok_or_else(|| fail("no format".into()))?;
        if format != INDEX_FORMAT {
            return Err(fail(format!("format {format:?}, not {INDEX_FORMAT:?}")));
        }
        let version = table.get("version").and_then(toml::Value::as_integer).ok_or_else(|| fail("no version".into()))?;
        if version != INDEX_VERSION {
            return Err(fail(format!("version {version}; this release reads version {INDEX_VERSION}")));
        }
        let mut files = BTreeMap::new();
        if let Some(found) = table.get("files") {
            let found = found.as_table().ok_or_else(|| fail("files is not a table".into()))?;
            for (path, stamp) in found {
                let stamp = stamp.as_str().ok_or_else(|| fail(format!("{path:?} is not a stamp")))?;
                files.insert(path.clone(), stamp.to_string());
            }
        }
        Ok(FilesIndex { files })
    }

    /// the index made again from the conversations in `convos` (each
    /// `<stamp>[-<slug>]/meta.json`; `z_archive/` and anything not a
    /// conversation skipped): every live file conversation. Two about one
    /// path: the one active last wins (`last-active`, else its stamp)
    pub fn rebuild(convos: &Path) -> FilesIndex {
        let mut best: BTreeMap<String, (i64, String)> = BTreeMap::new();
        let Ok(entries) = std::fs::read_dir(convos) else { return FilesIndex::default() };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(stamp) = name.get(..22).filter(|s| parse_stamp(s).is_some()) else { continue };
            let Some(meta) = std::fs::read_to_string(entry.path().join(META_FILE)).ok()
                .and_then(|t| serde_json::from_str::<Value>(&t).ok()) else { continue };
            let Some(path) = About::of_meta(&meta).live_file().map(String::from) else { continue };
            let when = meta.get("last-active").and_then(Value::as_str).and_then(iso_epoch)
                .or_else(|| parse_stamp(stamp)).unwrap_or(0);
            if best.get(&path).is_none_or(|(w, s)| (when, stamp) > (*w, s.as_str())) {
                best.insert(path, (when, stamp.to_string()));
            }
        }
        FilesIndex { files: best.into_iter().map(|(path, (_, stamp))| (path, stamp)).collect() }
    }
}

impl Store {
    /// the index made again from this store's conversations (`FilesIndex::rebuild`)
    pub fn rebuild_files_index(&self) -> FilesIndex {
        FilesIndex::rebuild(self.dir())
    }

    /// where this store keeps its index: `files.toml` in its `agents/`
    pub fn files_index_path(&self) -> std::path::PathBuf {
        self.dir().join(INDEX_FILE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_store_knows_its_index() {
        let store = Store::new("/x/convos");
        assert_eq!(store.files_index_path(), Path::new("/x/convos/files.toml"));
        assert_eq!(store.rebuild_files_index(), FilesIndex::default());
    }

    #[test]
    fn the_index_renders_reads_and_refuses_what_it_doesnt_know() {
        let index = FilesIndex { files: BTreeMap::from([("docs/a b.md".into(), "2026-11-13-231500+1100".into())]) };
        let text = index.render();
        assert_eq!(text, "format = \"mica-file-conversations\"\nversion = 1\n\n[files]\n\"docs/a b.md\" = \"2026-11-13-231500+1100\"\n");
        assert_eq!(FilesIndex::parse(&text).unwrap(), index);
        assert_eq!(FilesIndex::parse("format = \"mica-file-conversations\"\nversion = 1\n").unwrap(), FilesIndex::default());
        assert!(FilesIndex::parse("format = \"x\"\nversion = 1\n").unwrap_err().contains("not \"mica-file-conversations\""));
        assert!(FilesIndex::parse("format = \"mica-file-conversations\"\nversion = 2\n").unwrap_err().contains("version 2"));
        assert!(FilesIndex::parse("files = [").is_err());
        assert!(FilesIndex::parse("version = 1\n").is_err(), "no format");
        assert!(FilesIndex::parse("format = \"mica-file-conversations\"\n").is_err(), "no version");
        assert!(FilesIndex::parse("format = \"mica-file-conversations\"\nversion = 1\nfiles = 3\n").is_err());
        assert!(FilesIndex::parse("format = \"mica-file-conversations\"\nversion = 1\n[files]\na = 3\n").is_err());
    }

    #[test]
    fn the_index_is_rebuilt_from_the_conversations() {
        let convos = tempfile::tempdir().unwrap();
        let conversation = |name: &str, meta: Value| {
            let dir = convos.path().join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("meta.json"), meta.to_string()).unwrap();
        };
        let file = |path: &str| json!({"kind": "file", "path": path});
        conversation("2026-11-13-100000+1100-notes", json!({"about": file("docs/notes.md")}));
        conversation("2026-11-12-100000+1100", json!({"about": file("a.svg"), "last-active": "2026-11-14T09:00:00+11:00"}));
        // the same file, newer by stamp but active earlier: the other wins
        conversation("2026-11-13-120000+1100", json!({"about": file("a.svg"), "last-active": "2026-11-13T12:00:00+11:00"}));
        // a folder, an orphan, archived, not a conversation, no meta.json: none
        conversation("2026-11-13-130000+1100", json!({"cwd": "docs"}));
        conversation("2026-11-13-140000+1100", json!({"about": {"kind": "file", "path": "gone.md", "orphaned": true}}));
        conversation("z_archive", json!({"about": file("old.md")}));
        conversation("notes", json!({"about": file("x.md")}));
        std::fs::create_dir(convos.path().join("2026-11-13-150000+1100")).unwrap();
        let index = FilesIndex::rebuild(convos.path());
        assert_eq!(index.files, BTreeMap::from([("a.svg".into(), "2026-11-12-100000+1100".into()),
                                                 ("docs/notes.md".into(), "2026-11-13-100000+1100".into())]));
        assert_eq!(FilesIndex::rebuild(&convos.path().join("none")), FilesIndex::default());
    }
}
