import subprocess

from pathlib import Path

import pytest

import _version_skip as skip


LOCK = '[[package]]\nname = "mine"\nversion = "1.0.0"\n\n[[package]]\nname = "serde"\nversion = "1.0.1"\nsource = "registry+x"\n'
TOML = '[workspace.package]\nversion = "1.0.0"\n\n[dependencies]\nserde = { version = "1" }\n\n[other]\nversion = "9"\n'


def git_init(root: Path, files: dict[str, str]) -> None:
    root.mkdir(parents=True, exist_ok=True)
    for name, text in files.items():
        (root / name).parent.mkdir(parents=True, exist_ok=True)
        (root / name).write_text(text, encoding="utf-8")
    git = ["git", "-C", str(root), "-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"]
    subprocess.run([*git, "init", "-q"], check=True)
    subprocess.run([*git, "add", "."], check=True)
    subprocess.run([*git, "commit", "-q", "-m", "x"], check=True)


def test_a_toml_version_in_a_package_table_is_masked_and_others_are_not() -> None:
    masked = skip.mask_cargo_toml(TOML)

    assert '[workspace.package]\nversion = "*"' in masked
    assert 'serde = { version = "1" }' in masked
    assert '[other]\nversion = "9"' in masked


def test_a_lock_version_is_masked_for_a_path_package_only() -> None:
    masked = skip.mask_cargo_lock(LOCK)

    assert 'name = "mine"\nversion = "*"' in masked
    assert 'name = "serde"\nversion = "1.0.1"' in masked


def test_the_fingerprint_ignores_version_bumps_and_sees_code(tmp_path: Path) -> None:
    git_init(tmp_path, {"Cargo.toml": TOML, "Cargo.lock": LOCK, "a.rs": "fn a() {}\n"})
    before = skip.fingerprint({"r": tmp_path})

    (tmp_path / "Cargo.toml").write_text(TOML.replace('"1.0.0"', '"1.0.1"'), encoding="utf-8")
    (tmp_path / "Cargo.lock").write_text(LOCK.replace('name = "mine"\nversion = "1.0.0"', 'name = "mine"\nversion = "1.0.1"'), encoding="utf-8")
    assert skip.fingerprint({"r": tmp_path}) == before

    (tmp_path / "Cargo.lock").write_text(LOCK.replace('"1.0.1"', '"1.0.2"'), encoding="utf-8")
    assert skip.fingerprint({"r": tmp_path}) != before
    (tmp_path / "Cargo.lock").write_text(LOCK, encoding="utf-8")
    (tmp_path / "a.rs").write_text("fn b() {}\n", encoding="utf-8")
    assert skip.fingerprint({"r": tmp_path}) != before


def test_untracked_mail_and_agent_files_are_left_out_but_other_new_files_count(tmp_path: Path) -> None:
    git_init(tmp_path, {"a.rs": "x\n"})
    before = skip.fingerprint({"r": tmp_path})

    for name in (".microspace/mail/m.md", "x.agent/agent.json"):
        (tmp_path / name).parent.mkdir(parents=True, exist_ok=True)
        (tmp_path / name).write_text("churn", encoding="utf-8")
    assert skip.fingerprint({"r": tmp_path}) == before

    (tmp_path / "new.rs").write_text("y\n", encoding="utf-8")
    assert skip.fingerprint({"r": tmp_path}) != before


def test_a_deleted_tracked_file_is_left_out(tmp_path: Path) -> None:
    git_init(tmp_path, {"a.rs": "x\n"})
    (tmp_path / "a.rs").unlink()
    deleted = skip.fingerprint({"r": tmp_path})
    subprocess.run(["git", "-C", str(tmp_path), "rm", "-q", "--cached", "a.rs"], check=True)

    assert skip.fingerprint({"r": tmp_path}) == deleted


def test_an_unreadable_file_gives_no_fingerprint(tmp_path: Path) -> None:
    git_init(tmp_path, {"a.rs": "x\n"})
    (tmp_path / "a.rs").chmod(0)
    try:
        assert skip.safe_fingerprint({"r": tmp_path}) is None
    finally:
        (tmp_path / "a.rs").chmod(0o644)


def test_a_checkout_that_is_not_a_git_repo_gives_no_fingerprint(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("GIT_CEILING_DIRECTORIES", str(tmp_path.parent))
    assert skip.safe_fingerprint({"r": tmp_path}) is None
    with pytest.raises(skip.GitError):
        skip.fingerprint({"r": tmp_path / "missing"})


def test_the_record_round_trips_replaces_a_key_and_drops_the_oldest(tmp_path: Path) -> None:
    path   = tmp_path / "tmp" / "r.json"
    record = skip.Record()
    for number in range(skip.CAP + 2):
        record = record.with_clean(skip.Entry(f"k{number}", "f", "t"))
    record = record.with_clean(skip.Entry("k9", "g", "u"))
    record.to_path(path)

    loaded = skip.Record.from_path(path)

    assert [entry.key for entry in loaded.entries] == [f"k{n}" for n in range(2, 10)]
    assert not loaded.find("k0", "f")
    assert loaded.find("k9", "g") and not loaded.find("k9", "f")
    assert not loaded.without("k9", "g").find("k9", "g")


@pytest.mark.parametrize("text", ["not json", '{"a": 1}', '[{"key": "k"}]', '[1]'])
def test_a_malformed_record_counts_as_none(tmp_path: Path, text: str) -> None:
    path = tmp_path / "r.json"
    path.write_text(text, encoding="utf-8")

    assert skip.Record.from_path(path).entries == ()
    assert skip.Record.from_path(tmp_path / "absent.json").entries == ()
