"""
The record of a clean regen-goldens run and the fingerprint that decides a rerun
is needed: the same inputs as the clean run, version fields masked, need no rerun.
"""

import hashlib
import json
import re
import subprocess

from dataclasses import dataclass
from pathlib     import Path
from typing      import Self


type Fingerprint = str
type Key         = str

RECORD     = Path("tmp/regen-goldens-clean.json")
CAP        = 8
VERSION    = re.compile(r'^(\s*version\s*=\s*)"[^"]*"(\s*)$')
TABLE      = re.compile(r"^\s*\[\[?([^\]]*)\]?\]\s*$")
VERSIONED  = {"package", "workspace.package"}
LEFT_OUT   = (".microspace/",)


class GitError(Exception): ...


def mask_cargo_toml(text: str) -> str:
    table = ""
    out   = []
    for line in text.split("\n"):
        if header := TABLE.match(line):
            table = header.group(1).strip()
        elif table in VERSIONED and (found := VERSION.match(line)):
            line = f'{found.group(1)}"*"{found.group(2)}'
        out.append(line)
    return "\n".join(out)


def mask_cargo_lock(text: str) -> str:
    blocks = re.split(r"(?m)^(?=\[\[package\]\])", text)
    return "".join(_mask_block(block) for block in blocks)


def _mask_block(block: str) -> str:
    if not block.startswith("[[package]]") or re.search(r"(?m)^source\s*=", block):
        return block
    return re.sub(r'(?m)^(version\s*=\s*)"[^"]*"', r'\1"*"', block, count=1)


def fingerprint(checkouts: dict[str, Path]) -> Fingerprint:
    digest = hashlib.sha256()
    for name, root in sorted(checkouts.items()):
        digest.update(f"checkout {name}\0".encode())
        for relative in _files(root):
            path = root / relative
            if not path.is_file():
                continue
            data = path.read_bytes()
            match path.name:
                case "Cargo.toml": data = mask_cargo_toml(data.decode("utf-8", "replace")).encode()
                case "Cargo.lock": data = mask_cargo_lock(data.decode("utf-8", "replace")).encode()
            digest.update(f"{relative}\0{len(data)}\0".encode())
            digest.update(data)
    return digest.hexdigest()


def _files(root: Path) -> list[str]:
    tracked   = _git(root, "ls-files", "-z")
    untracked = [name for name in _git(root, "ls-files", "-z", "--others", "--exclude-standard") if not _left_out(name)]
    return sorted(set(tracked) | set(untracked))


def _left_out(name: str) -> bool:
    return name.startswith(LEFT_OUT) or any(part.endswith(".agent") for part in name.split("/")[:-1])


def _git(root: Path, *args: str) -> list[str]:
    try:
        done = subprocess.run(["git", "-C", str(root), *args], capture_output=True, text=True)
    except OSError as error:
        raise GitError(str(error))
    if done.returncode != 0:
        raise GitError(done.stderr.strip())
    return [name for name in done.stdout.split("\0") if name]


def safe_fingerprint(checkouts: dict[str, Path]) -> Fingerprint | None:
    try:
        return fingerprint(checkouts)
    except (GitError, OSError):
        return None


@dataclass(frozen=True)
class Entry:
    key:         Key
    fingerprint: Fingerprint
    at:          str


@dataclass(frozen=True)
class Record:
    entries: tuple[Entry, ...] = ()

    @classmethod
    def from_path(cls, path: Path = RECORD) -> Self:
        try:
            raw = json.loads(path.read_text(encoding="utf-8"))
            return cls(tuple(Entry(item["key"], item["fingerprint"], item["at"]) for item in raw))
        except (OSError, ValueError, KeyError, TypeError):
            return cls()

    def to_path(self, path: Path = RECORD) -> None:
        path.parent.mkdir(parents=True, exist_ok=True)
        temp = path.with_suffix(".json.tmp")
        temp.write_text(json.dumps([vars(entry) for entry in self.entries]), encoding="utf-8")
        temp.replace(path)

    def find(self, key: Key, prints: Fingerprint) -> Entry | None:
        return next((entry for entry in self.entries if entry.key == key and entry.fingerprint == prints), None)

    def with_clean(self, entry: Entry) -> Self:
        kept = [other for other in self.entries if other.key != entry.key]
        return type(self)(tuple([*kept, entry][-CAP:]))

    def without(self, key: Key, prints: Fingerprint) -> Self:
        return type(self)(tuple(entry for entry in self.entries if not (entry.key == key and entry.fingerprint == prints)))
