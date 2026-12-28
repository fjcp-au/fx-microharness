"""
Run the microspace's unsafe scripts in-process against a faked subprocess.run
that replays recorded cargo output (git runs for real), in a throwaway microspace layout.
"""

import runpy
import subprocess
import sys

from collections.abc import Callable
from dataclasses     import dataclass, field
from pathlib         import Path
from typing          import Any

import pytest


HERE     = Path(__file__).parent
FIXTURES = HERE / "fixtures"
SCRIPTS  = HERE.parent
SIBLINGS = ("fx-microloop", "fx-microtoolbox", "fx-microproxy")
REAL_RUN = subprocess.run

sys.path.insert(0, str(SCRIPTS))

import _sandbox  # noqa: E402


type Command = list[str]


@dataclass
class Reply:
    code:   int                       = 0
    text:   str                       = ""
    effect: Callable[[], None] | None = None

    @classmethod
    def from_fixture(cls, name: str, code: int) -> "Reply":
        return cls(code, (FIXTURES / name).read_text(encoding="utf-8"))


@dataclass
class FakeCargo:
    replies:  dict[str, Reply] = field(default_factory=dict)
    commands: list[Command]    = field(default_factory=list)
    envs:     list[dict]       = field(default_factory=list)

    def reply(self, fragment: str, reply: Reply) -> None:
        self.replies[fragment] = reply

    def __call__(self, command: Command, **kwargs: Any) -> subprocess.CompletedProcess[str]:
        self.commands.append(command)
        self.envs.append(kwargs.get("env") or {})
        if command[0] == "git":
            return REAL_RUN(command, **kwargs)
        shown = " ".join(command)
        reply = next((r for fragment, r in self.replies.items() if fragment in shown), Reply())
        if reply.effect:
            reply.effect()
        # the summarising scripts send cargo's output to their log file; a command with no stdout of its own
        # leaves it on the terminal, which capsys stands in for
        out = kwargs.get("stdout") or sys.stdout
        out.write(reply.text)
        out.flush()
        return subprocess.CompletedProcess(command, reply.code)


@dataclass
class Result:
    code: int
    out:  str
    err:  str = ""


@pytest.fixture
def microspace(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    root = tmp_path / "group" / "fx-microharness"
    root.mkdir(parents=True)
    for sibling in SIBLINGS:
        manifest = root.parent / sibling / "Cargo.toml"
        manifest.parent.mkdir(parents=True, exist_ok=True)
        manifest.write_text("[package]\n", encoding="utf-8")
    (root / ".microspace").mkdir()
    (root / ".microspace" / "regen-goldens.toml").write_text('inside-profile = "inside"\noutside-profile = "outside"\n', encoding="utf-8")
    monkeypatch.chdir(root)
    return root


@pytest.fixture
def cargo(monkeypatch: pytest.MonkeyPatch) -> FakeCargo:
    fake = FakeCargo()
    monkeypatch.setattr(subprocess, "run", fake)
    return fake


@pytest.fixture
def run_script(monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]):
    def run(name: str, *args: str, sandboxed: bool = True) -> Result:
        monkeypatch.setattr(sys, "argv", [name, *args])
        monkeypatch.setattr(_sandbox, "is_sandboxed", lambda: sandboxed)
        with pytest.raises(SystemExit) as exit_:
            runpy.run_path(str(SCRIPTS / f"{name}.py"), run_name="__main__")
        captured = capsys.readouterr()
        return Result(int(exit_.value.code or 0), captured.out, captured.err)
    return run
