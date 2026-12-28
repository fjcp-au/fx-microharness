//! The conversation store of a microspace: the one owner of `agents/`,
//! `meta.json`, `mica.lock`, `z_archive/` and the stamp. See the README.
//!
//! Modules:
//!
//! - `names`: the stamp, the slug, the IDs and the short name
//! - `meta`: `meta.json`
//! - `lock`: the flock and its payload, and who holds a conversation
//! - `packages`: the scan for agent packages (`<slug>.agent/`)
//! - `store`: list, resolve, create, rename, archive and delete
//! - `files`: the `files.toml` index of file conversations
//! - `confined`: a directory handle that follows no link, for code outside the sandbox that touches a path agents can write
//! - `to_bin`: the move to the Bin (the Finder's Trash) that a user's delete makes

pub mod confined;
pub mod files;
pub mod lock;
pub mod meta;
pub mod names;
pub mod packages;
pub mod placement;
pub mod store;
pub mod to_bin;

pub use lock::{Acquired, Lock, Recorded, LOCK_FILE};
pub use files::FilesIndex;
pub use meta::{Meta, MetaError};
pub use packages::Package;
pub use store::{ArchiveFailed, DeleteFailed, Entry, RenameFailed, Renamed, Store, Unresolved, ARCHIVE_DIR, AGENTS_DIR};
