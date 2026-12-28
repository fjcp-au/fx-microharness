# microharness-convos

The one owner of the agent folders on disk: `agents/`, a conversation's `meta.json`, its `mica.lock`, `z_archive/` and the stamp. Five programs read these folders (fx-microharness, the macro harness, mitp's file sessions and scratch, FXMacroscope, fx-macromail's `routing.py`); a change of format is made here and nowhere else. The record itself (`segments/`) stays in the core.

Depends on `microprotocol` alone. Not published to crates.io.


## Use from another repository

A git dependency pinned to a release tag of fx-microharness, as mitp does for `microprotocol`:

```toml
microharness-convos = { git = "https://github.com/fjcp-au/fx-microharness", tag = "vX.Y.Z" }
```

A program that does not link Rust (fx-macromail) calls `fx-microharness --list-agents --json` instead; the fields are in [functional-design.md](../../docs/functional-design.md), "Listing from the command line".


## The public API

- **`Store::new(agents_dir)`** --- a store over one microspace's `agents/`; a client names the microspace, not the paths
  - `Store::for_microspace(root)` --- `<root>/.microspace/agents/`, with `<root>/tmp/` as its tmp root
  - `Store::for_anonymous(folder)` --- an anonymous folder's `agents/` in its state dir (`$(user-state)/anonymous/<slug>/`), with no tmp root: nothing is written into the folder
  - `Store::with_root(root)` --- the store also reads the agent packages (`<name>.agent/`) a scan of the microspace at `root` finds; `for_microspace` sets it. `packages(fresh)` is the scan's result, `Store::packages` and `packages::scan(root)` give `Package`s (archived ones, copies and lost ones too)
  - `Store::for_folder(root)` --- the first when `<root>/.microspace/` is a directory, else the second
  - `list() -> Vec<Entry>` --- every conversation of both places, most recently active first; `z_archive/` and non-stamped folders are skipped; stale lock records are cleared as they are met. A package's `id` is its path from the microspace root and its `path` the package's `conversation/` folder
  - `resolve(arg) -> Result<PathBuf, Unresolved>` --- a full directory name (which wins outright, so `<stamp>` resolves beside `<stamp>-twin`), a stamp (prefix), a slug or a unique six-digit time; a package answers to its `id` (its path from the root) too, and a copy to that alone; a file agent answers to its file's path (relative to the root, with `$/` or `./`, or absolute), and an unnamed package to its folder's name when nothing else matches; a miss scans for packages once more before it says `NotFound`; `Unresolved::{NotFound, Ambiguous}` carry what matched, as display names. A part of a directory name or slug is no target here
  - `resolve_prefix(arg)` --- `resolve`, and when that finds nothing, the unique conversation whose directory name or slug starts with `arg`; what `resolve` answers (found or ambiguous) is its answer too. Not for a caller that deletes on the answer
  - `display_name(path)` and `display_listing()` --- what the human sees for an agent: its name, else a file agent's path, else its package's folder name (an old agent's six-digit time); each resolves back to its own agent, never a stamp
  - `is_held(path)` --- whether a live session holds this one conversation (a stale lock record is cleared on the way); `holder_pid(path)` --- its holder's pid where the lock records one
  - `create(is_taken)` / `new_path(is_taken)` --- a fresh `agents/<stamp>/`, stepping past a stamp the caller says is taken
  - `rename(path, name, own)` --- slug the name, refuse an empty one, a taken slug, an existing target and a conversation held by another session (`own` is the caller's own); `Renamed { path, moved }`
  - `archive(path)` --- move to `agents/z_archive/`; refused while held
  - `delete(path)`, `delete_hooked(path, own, before, on_failure)` --- take the lock, keep it through the removal
  - `locked_names(own)` --- the held conversations, other than the caller's own
- **The tmp folders** --- `Store::new(dir).with_tmp(microspace_tmp_dir)` gives the store a tmp root; without one none of this applies
  - `tmp_dir(conversation)` --- `<tmp root>/<stamp>`, named by the stamp so a rename keeps it; the harness passes it to the conversation's tools as `MICA_CONVERSATION_TMP`
  - `ensure_tmp(conversation)` --- make it (`create` does); `clear_tmp(conversation)` --- remove it (`archive` and `delete` do, once the conversation is gone)
  - `sweep_tmp(max_age, now, dry_run) -> Swept` --- remove each conversation's folder whose conversation no live session holds and in which nothing has been touched for `max_age`; a folder with no conversation is aged out the same way; entries not named by a stamp are left alone. The conversation's lock is taken while its folder is removed
  - `sweep_loose_tmp(max_age, now, dry_run) -> Swept` --- the backstop for the tools' own temp files (`TMPDIR` is `$/tmp/`): remove every other top-level entry of the tmp root in which nothing, however deep, has been touched for `max_age`; never a conversation's folder, and never a name in `KEEP_IN_TMP`; an entry in use is spared by its newest mtime, whatever it is
  - `KEEP_IN_TMP` --- the names the loose sweep never removes, whatever their age: `.gitkeep` and `.gitignore`, the files that keep `tmp/` in git; build caches are not kept ("if you care about it, don't put it in tmp")
  - `dry_run` removes nothing and returns in `removed` what a real run would remove, for the caller to log first
  - **A link is refused, never followed:** the tmp functions go through `confined::Dir` handles (below), so a `tmp/` that is a link, or a link inside it, deletes nothing outside it; a link named like a stamp is unlinked, not followed; `tmp_refusal()` returns the `LinkRefused` (path and target) for the start-up warning, and `create` ignores it
- **`confined`** --- the confined handle for unsandboxed code that touches a path agents can write: `Dir::open_root` opens a root agents cannot write (resolving it once), and every operation below it (`open_dir`, `open_rel`, `create_dir_all`, `entries`, `remove_entry`, `remove_contents`, `rename_into`, `write_new`) is relative to the handle, each component opened `O_DIRECTORY | O_NOFOLLOW`, so a link at any component fails with `LinkRefused` and a link swapped in between a check and a removal is never followed; `Dir::open_real` and `Dir::read_real` open a canonical path that is not below such a root (a link the prompt reader was allowed to follow) with no link in it followed (`O_NOFOLLOW_ANY` on macOS, a walk of handles elsewhere), so a swap after the check is refused
  - `Swept { removed, kept, failed }` --- what a sweep did
- **`Entry`** --- `stamp`, `id`, `slug`, `short`, `last_active`, `held`, `about` (stable); `last_human` (an `Option`: when a human last spoke to it, from meta's `last-human`; None when never or from an older MICA); `name`, `holder`, `path` (may change); `package` (a package's path from the root), `lost` (a file agent whose file is gone), `copy` (a package copied from another of its stamp) and `clash` (a folder agent that lost its name to one the old store keeps, or else to the earlier stamp: its `slug` is none) are in `to_json()` only when set; `to_json()` is the item of the JSON listing, `last_human` in it only when set
- **`Lock::acquire(path)`** --- `Acquired::{Held(Lock), Busy}`: a `flock` on `mica.lock` with a JSON payload (`pid`, `started`, `host`: the machine's id, so a record another machine wrote is told from this one's; one with no `host` counts as this machine's); `release()` empties the payload; `lock::probe(path)` and `lock::recorded(path)` read it, and clear a record whose holder is dead or is not a MICA program
- **`Meta`** --- `meta.json` (format `mica-conversation-meta`, version 2: `provider`, `model`, `last-active`, `last-human`, `cwd`, `about`, `name`; unknown keys are kept); written by a temp file and a rename
  - `Meta::read(path)` --- empty when the file is missing or won't read; `Meta::load(path) -> Result<Option<Meta>, MetaError>` --- `Ok(None)` when it is missing, and `MetaError::{Io, NotAnObject, NotThisFormat}` when it exists but won't read, so a caller can refuse it rather than compare against `Meta::default()`
  - `Meta::write(path)` and `Meta::update(path, change)` return `io::Result<()>`; a caller that can live without the write (a failed one costs the pin, never the session) ignores the result
- **`FilesIndex`** --- `agents/files.toml`, a file's path to its agent's stamp: `render`, `parse` (an error for another format or version, or TOML that won't read), `rebuild(convos)` (every live file conversation; two about one path, the one active last wins); `Store::rebuild_files_index()` and `Store::files_index_path()`. mitp's own copy goes once it takes the crate
  - the file is shared with the macro harness (maha), which writes it; this crate only reads it today and its own locks are on `<agent>/mica.lock`
  - any writer of `files.toml` (this crate included, if it ever writes) must hold an exclusive `flock` on the agent store's own directory (`agents/`) for its whole read-modify-write, and write by a unique temp name then an atomic rename, so no writer on another thread or harness loses an entry; maha does this in one locked step, `files::update_index` in `macroharness-spaces`
- **`names`** --- `stamp_of`, `slug_of`, `slug`, `conversation_time`, `short_name(path, all)`, `stamp_iso`


## The short name

The slug if there is one; else the stamp's last six digits (`HHMMSS`) if no other unnamed conversation of the microspace has them; else the full stamp.


## The JSON listing

`fx-microharness --list-agents --json` prints one JSON array; each item is `Entry::to_json()`. `stamp`, `id`, `slug`, `short`, `last_active`, `held` and `about` are stable; `last_human` (RFC 3339) is there only for a conversation a human has spoken to; `name` and `holder` may change; a new field may be added, so read the fields you use by name and ignore the rest.
