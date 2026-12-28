# ---
# description: "Regenerate the golden files for the scenario tests and the recorded JSONL session; its profiles come from .microspace/regen-goldens.toml. Plain, it runs inside the sandbox: the golden tests of the nextest inside-profile. Called with unsandboxed: true (the human approves each call), it runs on the host: those of the outside-profile (a scenario that needs the host). A repo naming neither profile has not sorted its tests: the plain call refuses, and the unsandboxed call runs everything under the ci profile. A call whose inputs differ from the last clean run (one that rewrote no golden) only in version fields skips, running nothing; pass rerun to run anyway. Returns a short summary; the full output is in tmp/regen-goldens.log"
#
# args:
#   - name:        rerun
#     description: "true: run even when only version fields changed since the last clean run (after a toolchain change)"
#     arg-type:    boolean
#
# when:        a change alters what the scenario tests or the recorded session expect
# timeout:     900
# stdout:      the verdict and where it ran, nextest's totals for each run, every failing test with the first lines of its output, the changed golden files, and the full log's path
# ---

import hashlib
import re
import subprocess
import sys
import tomllib

from argparse    import ArgumentParser
from dataclasses import dataclass
from datetime    import datetime
from pathlib     import Path
from typing      import Self

sys.path.insert(0, str(Path(__file__).parent))

import _version_skip as skip  # noqa: E402
from _sandbox      import is_sandboxed  # noqa: E402
from _test_summary import Log           # noqa: E402


# the scenarios run tmp/target/debug/fx-microharness (the workspace's target dir,
# per .cargo/config.toml), which runs its core, its toolbox and its session proxy
# from beside its own binary; fx-microloop, fx-microtoolbox and fx-microproxy
# build in their own repos, beside this one in fx-agents/, so they are built here first. The tests' fake model serves on a Unix
# socket, which the micro core reaches only built with its `unix-endpoint` feature (off in a shipped build)
UNIX_ENDPOINT = "microloop/unix-endpoint"
SIBLINGS = [("the micro core",    "../fx-microloop/Cargo.toml", ["--features", UNIX_ENDPOINT]),
            ("the toolbox",       "../fx-microtoolbox/Cargo.toml", []),
            ("the session proxy", "../fx-microproxy/Cargo.toml", [])]

CONFIG   = Path(".microspace/regen-goldens.toml")
KEYS     = ("inside-profile", "outside-profile")
PROFILE  = re.compile(r"[A-Za-z0-9][A-Za-z0-9_.-]*")
UNSORTED = "ci"
TARGET   = ("tmp", "target")

# each golden is its own file, so nextest's process per test is safe; the
# recorded JSONL session in docs/protocol-session.jsonl carries 0.0.0-fixture
# in its hello line and is checked by jsonl_mode, not scenarios; a profile may hold
# none of a run's tests (the outside one has no recorded session), which passes
RUNS    = [("scenarios",            ["--test", "scenarios"]),
           ("the recorded session", ["--test", "jsonl_mode", "the_recorded_session_fixture_is_what_serve_sends"])]
SESSION = "docs/protocol-session.jsonl"

# a wildcard pathspec must match the whole file path (git prefix-matches only
# up to the first wildcard), so `crates/*/tests/golden/` matched no file; every
# untracked file is listed, not just its directory, so a new golden shows by name
GOLDENS = ["git", "status", "--porcelain", "--untracked-files=all", "--", ":(glob)crates/*/tests/golden/**", SESSION]


type GitPath  = str
type Snapshot = dict[GitPath, "Entry"]
type Profile  = str


@dataclass(frozen=True)
class Entry:
    status: str
    digest: str | None

    @property
    def mark(self) -> str:
        if self.digest is None or "D" in self.status:
            return "deleted"
        if self.status == "??" or self.status.startswith("A"):
            return "new"
        return "changed"


class ConfigError(Exception): ...


@dataclass(frozen=True)
class Config:
    inside_profile:  Profile | None
    outside_profile: Profile | None

    @classmethod
    def from_path(cls, path: Path) -> Self:
        if not path.is_file():
            return cls(None, None)
        try:
            table = tomllib.loads(path.read_text(encoding="utf-8"))
        except tomllib.TOMLDecodeError as error:
            raise ConfigError(f"{path}: {error}")
        if unknown := sorted(set(table) - set(KEYS)):
            raise ConfigError(f"{path}: unknown key {', '.join(unknown)} (the keys are {', '.join(KEYS)})")
        for key, value in table.items():
            if not isinstance(value, str) or not PROFILE.fullmatch(value):
                raise ConfigError(f"{path}: {key} must be a nextest profile name: letters, digits, _, - and ., starting with a letter or digit")
        config = cls(table.get("inside-profile"), table.get("outside-profile"))
        if config.inside_profile is not None and config.inside_profile == config.outside_profile:
            raise ConfigError(f"{path}: inside-profile and outside-profile name the same profile, {config.inside_profile}; each test belongs to one")
        return config


@dataclass(frozen=True)
class Stop:
    text: str
    code: int


@dataclass(frozen=True)
class Plan:
    profile: Profile
    where:   str

    @classmethod
    def choose(cls, config: Config, sandboxed: bool) -> Self | Stop:
        if config.inside_profile is None and config.outside_profile is None:
            if sandboxed:
                return Stop(f"golden regen REFUSED: this repo has not sorted its tests: run regen-goldens with unsandboxed: true, which runs everything as before ({CONFIG} names neither {' nor '.join(KEYS)})", 1)
            return cls(UNSORTED, "outside the sandbox, every test")
        match (sandboxed, config.inside_profile if sandboxed else config.outside_profile):
            case (True, None):  return Stop(f"golden regen NOT RUN: {CONFIG} names no inside-profile: every golden test runs outside the sandbox, with regen-goldens and unsandboxed: true", 0)
            case (False, None): return Stop(f"golden regen NOT RUN: {CONFIG} names no outside-profile: every golden test runs inside the sandbox, with plain regen-goldens", 0)
            case (True, own):   return cls(own, "inside the sandbox")
            case (_, own):      return cls(own, "outside the sandbox")

    def command(self, *selection: str) -> list[str]:
        return ["cargo", "nextest", "run", "-p", "microharness", "--features", "microharness-core/unix-endpoint",
                "--profile", self.profile, "--no-tests=pass", *selection]


def main() -> int:
    args = _create_arg_parser().parse_args()
    try:
        config = Config.from_path(CONFIG)
    except ConfigError as error:
        print(f"ERROR: {error}", file=sys.stderr)
        return 1
    plan = Plan.choose(config, is_sandboxed())
    if isinstance(plan, Stop):
        print(plan.text)
        return plan.code
    if link := _link_under(TARGET):
        print(f"golden regen NOT RUN: {link} is a link, and this script writes there, on the host when it is called with unsandboxed: true; remove the link")
        return 1
    key       = f"{plan.profile}|{plan.where}"
    prints    = skip.safe_fingerprint({"this repo": Path("."), **{name: Path(manifest).parent for name, manifest, _ in SIBLINGS}})
    record    = skip.Record.from_path()
    if prints is not None and args.rerun != "true" and (clean := record.find(key, prints)):
        print(f"golden regen NOT RUN (skipped): only version fields changed since the clean run at {clean.at}, same profile and sandbox side; no build or test ran. Pass rerun to run it")
        return 0
    log = Log.from_name("regen-goldens")

    for name, manifest, features in SIBLINGS:
        if not Path(manifest).is_file():
            print(f"golden regen FAILED: {manifest} is not checked out")
            return 1
        build = log.run(["cargo", "build", "--manifest-path", manifest, "--target-dir", "/".join(TARGET), *features])
        if not build.ok:
            _forget(record, key, prints)
            log.show(f"golden regen FAILED: {name} did not build (exit {build.code})", *build.report())
            return build.code

    before = _snapshot(log, "before")
    totals = []
    for name, selection in RUNS:
        run = log.run(plan.command(*selection), {"UPDATE_GOLDEN": "1"})
        if not run.ok:
            _forget(record, key, prints)
            log.show(f"golden regen FAILED at {name} (exit {run.code})", run.nextest_summary(), *run.report())
            return run.code
        totals.append(f"{name}: {run.nextest_summary() or 'no nextest totals'}")

    after = _snapshot(log, "after")
    if prints is not None and before == after:
        record.with_clean(skip.Entry(key, prints, datetime.now().astimezone().isoformat(timespec="seconds"))).to_path()
    log.show(f"golden regen DONE ({plan.where}: nextest profile {plan.profile})", *totals, *_changes(before, after))
    return 0


def _forget(record: skip.Record, key: str, prints: str | None) -> None:
    if prints is not None:
        record.without(key, prints).to_path()


# the first of tmp/ and tmp/target/ that is a link, so a host run never writes through one
def _link_under(parts: tuple[str, ...]) -> str | None:
    paths = (Path(*parts[:end]) for end in range(1, len(parts) + 1))
    return next((str(path) for path in paths if path.is_symlink()), None)


# the git status before and after the runs, with each listed file's content
# digest, so a golden that was already dirty and is rewritten again still shows
def _snapshot(log: Log, when: str) -> Snapshot:
    status = subprocess.run(GOLDENS, capture_output=True, text=True).stdout.rstrip("\n")
    log.note(f"$ {' '.join(GOLDENS)}   # {when} the runs\n{status}")
    return {line[3:]: Entry(line[:2], _digest(Path(line[3:]))) for line in status.splitlines() if line}


def _digest(path: Path) -> str | None:
    return hashlib.sha256(path.read_bytes()).hexdigest() if path.is_file() else None


def _changes(before: Snapshot, after: Snapshot) -> list[str]:
    rewritten = sorted(path for path in before.keys() | after.keys() if before.get(path) != after.get(path))
    untouched = sorted(path for path in before if path not in rewritten)
    lines     = [] if not untouched else [f"already differing from HEAD before the run, untouched by it: {', '.join(untouched)}"]
    if not rewritten:
        return [*lines, "no golden files rewritten"]
    # a golden that vanishes from the status was rewritten back to what HEAD has
    marks = {path: after[path].mark if path in after else "changed" for path in rewritten}
    return [*lines, "goldens rewritten by this run:", *(f"  {marks[path]:<8} {path}" for path in rewritten),
            "review them with `git diff` before committing"]


def _create_arg_parser() -> ArgumentParser:
    parser = ArgumentParser(description="Regenerate the scenario tests' golden files")
    parser.add_argument("--rerun", choices=("true", "false"), default="false")
    return parser


if __name__ == "__main__":
    raise SystemExit(main())
