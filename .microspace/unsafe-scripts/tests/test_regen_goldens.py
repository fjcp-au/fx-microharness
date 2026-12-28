import shutil
import subprocess

from pathlib import Path

import pytest

from conftest import Reply


PASSING = "────────────\n     Summary [   4.200s] 31 tests run: 31 passed, 0 skipped\n"
GOLDEN  = Path("crates/microharness/tests/golden")
SESSION = Path("docs/protocol-session.jsonl")
VERSION = GOLDEN / "slash_version.txt"


@pytest.fixture
def repo(microspace: Path) -> Path:
    for path, text in ((VERSION, "v1.64.0\n"), (GOLDEN / "help.txt", "help\n"), (SESSION, '{"hello":"v1.64.0"}\n')):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
    git = ["git", "-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"]
    subprocess.run([*git, "init", "-q"], check=True)
    subprocess.run([*git, "add", "."], check=True)
    subprocess.run([*git, "commit", "-q", "-m", "goldens"], check=True)
    return microspace


def rewrite(*edits: tuple[Path, str | None]) -> Reply:
    def effect() -> None:
        for path, text in edits:
            if text is None:
                path.unlink()
            else:
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(text, encoding="utf-8")
    return Reply(0, PASSING, effect)


def test_a_regen_lists_every_golden_it_rewrote(repo: Path, cargo, run_script) -> None:
    cargo.reply("--test scenarios", rewrite((VERSION, "v1.65.0\n"), (GOLDEN / "new_one.txt", "new\n"), (GOLDEN / "help.txt", None)))
    cargo.reply("--test jsonl_mode", rewrite((SESSION, '{"hello":"v1.65.0"}\n')))

    result = run_script("regen-goldens")

    assert result.code == 0
    assert result.out.splitlines() == [
        "golden regen DONE (inside the sandbox: nextest profile inside)",
        "scenarios: Summary [   4.200s] 31 tests run: 31 passed, 0 skipped",
        "the recorded session: Summary [   4.200s] 31 tests run: 31 passed, 0 skipped",
        "goldens rewritten by this run:",
        "  deleted  crates/microharness/tests/golden/help.txt",
        "  new      crates/microharness/tests/golden/new_one.txt",
        "  changed  crates/microharness/tests/golden/slash_version.txt",
        "  changed  docs/protocol-session.jsonl",
        "review them with `git diff` before committing",
        f"full log: {repo / 'tmp' / 'regen-goldens.log'} (read-file or grep it)",
    ]


def test_a_dirty_golden_rewritten_again_is_listed_and_an_untouched_one_is_noted(repo: Path, cargo, run_script) -> None:
    VERSION.write_text("v1.64.1\n", encoding="utf-8")
    (GOLDEN / "help.txt").write_text("edited by hand\n", encoding="utf-8")
    cargo.reply("--test scenarios", rewrite((VERSION, "v1.65.0\n")))
    cargo.reply("nextest", Reply(0, PASSING))

    lines = run_script("regen-goldens").out.splitlines()

    assert "already differing from HEAD before the run, untouched by it: crates/microharness/tests/golden/help.txt" in lines
    assert "  changed  crates/microharness/tests/golden/slash_version.txt" in lines
    assert not any("protocol-session" in line for line in lines)


def test_a_golden_rewritten_back_to_head_is_changed(repo: Path, cargo, run_script) -> None:
    VERSION.write_text("stale\n", encoding="utf-8")
    cargo.reply("--test scenarios", rewrite((VERSION, "v1.64.0\n")))
    cargo.reply("nextest", Reply(0, PASSING))

    lines = run_script("regen-goldens").out.splitlines()

    assert "  changed  crates/microharness/tests/golden/slash_version.txt" in lines


def test_files_outside_the_goldens_are_ignored(repo: Path, cargo, run_script) -> None:
    cargo.reply("nextest", rewrite((Path("README.md"), "readme\n"), (Path("crates/microharness/tests/other.txt"), "x\n")))

    lines = run_script("regen-goldens").out.splitlines()

    assert "no golden files rewritten" in lines


def test_the_snapshots_go_to_the_log(repo: Path, cargo, run_script) -> None:
    cargo.reply("--test scenarios", rewrite((VERSION, "v1.65.0\n")))
    cargo.reply("nextest", Reply(0, PASSING))

    run_script("regen-goldens")

    log = (repo / "tmp" / "regen-goldens.log").read_text(encoding="utf-8")
    assert "# before the runs\n" in log
    assert "# after the runs\n M crates/microharness/tests/golden/slash_version.txt" in log


def test_the_runs_set_update_golden(microspace: Path, cargo, run_script) -> None:
    cargo.reply("nextest", Reply(0, PASSING))

    run_script("regen-goldens")

    runs = [(command, env) for command, env in zip(cargo.commands, cargo.envs) if "nextest" in command]
    assert [command[-1] for command, _ in runs] == ["scenarios", "the_recorded_session_fixture_is_what_serve_sends"]
    assert all(env["UPDATE_GOLDEN"] == "1" for _, env in runs)
    log = (microspace / "tmp" / "regen-goldens.log").read_text(encoding="utf-8")
    assert "$ UPDATE_GOLDEN=1 cargo nextest run -p microharness --features microharness-core/unix-endpoint --profile inside --no-tests=pass --test scenarios" in log


def profiles_run(cargo) -> list[str]:
    return [command[command.index("--profile") + 1] for command in cargo.commands if "nextest" in command]


def test_the_twin_runs_the_outside_profile(repo: Path, cargo, run_script) -> None:
    cargo.reply("nextest", Reply(0, PASSING))

    result = run_script("regen-goldens", sandboxed=False)

    assert result.out.splitlines()[0] == "golden regen DONE (outside the sandbox: nextest profile outside)"
    assert profiles_run(cargo) == ["outside", "outside"]


def test_an_unsorted_repo_is_refused_inside_and_runs_everything_outside(microspace: Path, cargo, run_script) -> None:
    (microspace / ".microspace" / "regen-goldens.toml").unlink()
    cargo.reply("nextest", Reply(0, PASSING))

    refused = run_script("regen-goldens")

    assert refused.code == 1 and refused.out.startswith("golden regen REFUSED: this repo has not sorted its tests: run regen-goldens with unsandboxed: true")
    assert cargo.commands == []
    outside = run_script("regen-goldens", sandboxed=False)
    assert outside.code == 0 and outside.out.startswith("golden regen DONE (outside the sandbox, every test: nextest profile ci)")
    assert profiles_run(cargo) == ["ci", "ci"]


@pytest.mark.parametrize(("config", "sandboxed", "says"), [
    ('outside-profile = "outside"\n', True,  "names no inside-profile"),
    ('inside-profile = "inside"\n',   False, "names no outside-profile"),
])
def test_a_side_with_no_profile_runs_nothing(microspace: Path, cargo, run_script, config: str, sandboxed: bool, says: str) -> None:
    (microspace / ".microspace" / "regen-goldens.toml").write_text(config, encoding="utf-8")

    result = run_script("regen-goldens", sandboxed=sandboxed)

    assert result.code == 0 and result.out.startswith("golden regen NOT RUN: ") and says in result.out
    assert cargo.commands == []


@pytest.mark.parametrize(("config", "says"), [
    ('inside-profile = "inside"\nfloor = 3\n',                "unknown key floor"),
    ('inside-profile = "-bad"\n',                             "inside-profile must be a nextest profile name"),
    ('inside-profile = 3\n',                                  "inside-profile must be a nextest profile name"),
    ('inside-profile = "same"\noutside-profile = "same"\n', "name the same profile, same"),
    ('inside-profile = \n',                                   "regen-goldens.toml: "),
])
def test_a_bad_config_is_an_error(microspace: Path, cargo, run_script, config: str, says: str) -> None:
    (microspace / ".microspace" / "regen-goldens.toml").write_text(config, encoding="utf-8")

    result = run_script("regen-goldens")

    assert result.code == 1 and result.err.startswith("ERROR: ") and says in result.err
    assert cargo.commands == []


@pytest.mark.parametrize("linked", ["tmp", "tmp/target"])
def test_a_link_in_the_target_path_is_refused(microspace: Path, tmp_path: Path, cargo, run_script, linked: str) -> None:
    elsewhere = tmp_path / "elsewhere"
    elsewhere.mkdir()
    (microspace / linked).parent.mkdir(parents=True, exist_ok=True)
    (microspace / linked).symlink_to(elsewhere)

    result = run_script("regen-goldens", sandboxed=False)

    assert result.code == 1 and result.out == f"golden regen NOT RUN: {linked} is a link, and this script writes there, on the host when it is called with unsandboxed: true; remove the link\n"
    assert cargo.commands == []


def test_the_micro_core_is_built_with_its_unix_endpoint_feature_and_the_others_without(microspace: Path, cargo, run_script) -> None:
    cargo.reply("nextest", Reply(0, PASSING))

    run_script("regen-goldens")

    builds = [command for command in cargo.commands if "build" in command]
    assert [("--features" in command, "microloop/unix-endpoint" in command) for command in builds] == [(True, True), (False, False), (False, False)]


def test_no_change_says_so(repo: Path, cargo, run_script) -> None:
    cargo.reply("nextest", Reply(0, PASSING))

    result = run_script("regen-goldens")

    assert "no golden files rewritten" in result.out.splitlines()


def test_a_failing_run_names_its_failures(microspace: Path, cargo, run_script) -> None:
    cargo.reply("--test scenarios", Reply.from_fixture("nextest-failing.log", 100))

    result = run_script("regen-goldens")

    assert result.code == 100
    lines = result.out.splitlines()
    assert lines[:4] == [
        "golden regen FAILED at scenarios (exit 100)",
        "Summary [  30.031s] 4 tests run: 1 passed, 2 failed, 1 timed out, 0 skipped",
        "3 failed:",
        "FAIL probe tests::fails_panic",
    ]
    assert not any("jsonl_mode" in command for command in cargo.commands)


def test_a_sibling_build_failure_stops_it(microspace: Path, cargo, run_script) -> None:
    cargo.reply("fx-microproxy", Reply.from_fixture("build-error.log", 101))

    result = run_script("regen-goldens")

    assert result.code == 101
    assert result.out.splitlines()[0] == "golden regen FAILED: the session proxy did not build (exit 101)"


def test_a_missing_sibling_is_refused(microspace: Path, cargo, run_script) -> None:
    (microspace.parent / "fx-microproxy" / "Cargo.toml").unlink()

    result = run_script("regen-goldens")

    assert result.code == 1
    assert result.out == "golden regen FAILED: ../fx-microproxy/Cargo.toml is not checked out\n"


TOML = '[workspace.package]\nversion = "1.0.0"\n'
SKIPPED = "golden regen NOT RUN (skipped): only version fields changed since the clean run at "


@pytest.fixture
def tracked(microspace: Path) -> Path:
    git = ["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"]
    (microspace / "Cargo.toml").write_text(TOML, encoding="utf-8")
    (microspace.parent / "fx-microloop" / "Cargo.toml").write_text('[package]\nversion = "1.0.0"\n', encoding="utf-8")
    for path, text in ((VERSION, "v1\n"), (SESSION, "{}\n")):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
    (microspace / ".gitignore").write_text("/tmp/*\n", encoding="utf-8")
    for root in (microspace, *(microspace.parent / name for name in ("fx-microloop", "fx-microtoolbox", "fx-microproxy"))):
        subprocess.run(["git", "-C", str(root), *git, "init", "-q"], check=True)
        subprocess.run(["git", "-C", str(root), "add", "."], check=True)
        subprocess.run(["git", "-C", str(root), *git, "commit", "-q", "-m", "x"], check=True)
    return microspace


def builds_and_runs(cargo) -> int:
    return sum(1 for command in cargo.commands if command[0] == "cargo")


def test_a_version_only_bump_after_a_clean_run_skips(tracked: Path, cargo, run_script) -> None:
    cargo.reply("nextest", Reply(0, PASSING))
    assert run_script("regen-goldens").code == 0
    ran = builds_and_runs(cargo)
    (tracked / "Cargo.toml").write_text(TOML.replace("1.0.0", "1.0.1"), encoding="utf-8")
    (tracked.parent / "fx-microloop" / "Cargo.toml").write_text('[package]\nversion = "2.0.0"\n', encoding="utf-8")

    result = run_script("regen-goldens")

    assert result.code == 0 and result.out.startswith(SKIPPED) and result.out.rstrip().endswith("Pass rerun to run it")
    assert builds_and_runs(cargo) == ran


@pytest.mark.parametrize("change", ["code", "golden", "sibling"])
def test_a_real_change_runs_again(tracked: Path, cargo, run_script, change: str) -> None:
    cargo.reply("nextest", Reply(0, PASSING))
    run_script("regen-goldens")
    ran = builds_and_runs(cargo)
    target = {"code": tracked / "a.rs", "golden": tracked / VERSION, "sibling": tracked.parent / "fx-microproxy" / "a.rs"}[change]
    target.write_text("changed\n", encoding="utf-8")

    result = run_script("regen-goldens")

    assert result.out.startswith("golden regen DONE") and builds_and_runs(cargo) > ran


def test_a_dependency_version_change_runs_again(tracked: Path, cargo, run_script) -> None:
    cargo.reply("nextest", Reply(0, PASSING))
    run_script("regen-goldens")
    (tracked / "Cargo.toml").write_text(TOML + '[dependencies]\nserde = { version = "2" }\n', encoding="utf-8")

    assert run_script("regen-goldens").out.startswith("golden regen DONE")


def test_the_other_sandbox_side_runs(tracked: Path, cargo, run_script) -> None:
    cargo.reply("nextest", Reply(0, PASSING))
    run_script("regen-goldens")

    assert run_script("regen-goldens", sandboxed=False).out.startswith("golden regen DONE (outside")


def test_another_profile_on_the_same_side_runs(tracked: Path, cargo, run_script) -> None:
    cargo.reply("nextest", Reply(0, PASSING))
    run_script("regen-goldens")
    config = tracked / ".microspace" / "regen-goldens.toml"
    config.write_text('inside-profile = "inside2"\noutside-profile = "outside"\n', encoding="utf-8")

    assert run_script("regen-goldens").out.startswith("golden regen DONE (inside")


def test_a_run_that_rewrote_goldens_leaves_no_record(tracked: Path, cargo, run_script) -> None:
    cargo.reply("--test scenarios", rewrite((VERSION, "v2\n")))
    run_script("regen-goldens")
    assert not (tracked / "tmp" / "regen-goldens-clean.json").exists()
    cargo.reply("--test scenarios", Reply(0, PASSING))

    assert run_script("regen-goldens").out.startswith("golden regen DONE")
    assert run_script("regen-goldens").out.startswith(SKIPPED)


def test_a_failed_run_removes_its_record(tracked: Path, cargo, run_script) -> None:
    cargo.reply("nextest", Reply(0, PASSING))
    run_script("regen-goldens")
    cargo.replies.clear()
    cargo.reply("--test scenarios", Reply.from_fixture("nextest-failing.log", 100))

    assert run_script("regen-goldens", "--rerun", "true").code == 100
    cargo.reply("--test scenarios", Reply(0, PASSING))
    assert run_script("regen-goldens").out.startswith("golden regen DONE")


def test_a_failed_build_removes_its_record(tracked: Path, cargo, run_script) -> None:
    cargo.reply("nextest", Reply(0, PASSING))
    run_script("regen-goldens")
    cargo.replies.clear()
    cargo.reply("fx-microproxy", Reply.from_fixture("build-error.log", 101))

    assert run_script("regen-goldens", "--rerun", "true").code == 101
    cargo.reply("fx-microproxy", Reply(0))
    assert run_script("regen-goldens").out.startswith("golden regen DONE")


def test_rerun_runs_and_records(tracked: Path, cargo, run_script) -> None:
    cargo.reply("nextest", Reply(0, PASSING))
    run_script("regen-goldens")

    assert run_script("regen-goldens", "--rerun", "true").out.startswith("golden regen DONE")
    assert run_script("regen-goldens").out.startswith(SKIPPED)


def test_a_malformed_record_runs(tracked: Path, cargo, run_script) -> None:
    cargo.reply("nextest", Reply(0, PASSING))
    run_script("regen-goldens")
    (tracked / "tmp" / "regen-goldens-clean.json").write_text("garbage", encoding="utf-8")

    assert run_script("regen-goldens").out.startswith("golden regen DONE")


def test_a_sibling_that_is_not_a_git_repo_means_no_skip_and_no_record(tracked: Path, cargo, run_script, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("GIT_CEILING_DIRECTORIES", str(tracked.parent.parent))
    shutil.rmtree(tracked.parent / "fx-microtoolbox" / ".git")
    cargo.reply("nextest", Reply(0, PASSING))
    run_script("regen-goldens")

    assert run_script("regen-goldens").out.startswith("golden regen DONE")
    assert not (tracked / "tmp" / "regen-goldens-clean.json").exists()
