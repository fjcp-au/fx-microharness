import ctypes

import pytest

import _sandbox


def test_the_kernel_is_asked() -> None:
    assert isinstance(_sandbox.is_sandboxed(), bool)


def test_a_kernel_that_cannot_be_asked_counts_as_the_sandbox(monkeypatch: pytest.MonkeyPatch) -> None:
    def refuse(_: object) -> None:
        raise OSError("no such library")
    monkeypatch.setattr(ctypes, "CDLL", refuse)

    assert _sandbox.is_sandboxed() is True
