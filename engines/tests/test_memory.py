"""The worker's memory housekeeping: the MLX cache cap and releasing caches between jobs."""

from __future__ import annotations

import sys
import types

import pytest

from kinokiln_worker import memory


class FakeMLX(types.ModuleType):
    def __init__(self) -> None:
        super().__init__("mlx.core")
        self.cache_limit: int | None = None
        self.cleared = 0

    def set_cache_limit(self, limit: int) -> int:
        self.cache_limit = limit
        return 0

    def clear_cache(self) -> None:
        self.cleared += 1


@pytest.fixture
def mlx(monkeypatch):
    fake = FakeMLX()
    monkeypatch.setitem(sys.modules, "mlx.core", fake)
    monkeypatch.setattr(memory, "_configured", False)
    return fake


@pytest.mark.parametrize(
    ("raw", "expected"),
    [("4", 4_000_000_000), ("0.5", 500_000_000), ("0", 0), ("", None), ("lots", None), ("-1", None)],
)
def test_cache_limit_comes_from_the_environment(monkeypatch, raw, expected):
    monkeypatch.setenv("KINOKILN_MLX_CACHE_GB", raw)
    assert memory.cache_limit_bytes() == expected


def test_configure_caps_the_cache_once(monkeypatch, mlx):
    monkeypatch.setenv("KINOKILN_MLX_CACHE_GB", "4")
    memory.configure()
    assert mlx.cache_limit == 4_000_000_000
    mlx.cache_limit = None
    memory.configure()
    assert mlx.cache_limit is None, "applied once per process"


def test_configure_leaves_the_default_without_a_setting(monkeypatch, mlx):
    monkeypatch.delenv("KINOKILN_MLX_CACHE_GB", raising=False)
    memory.configure()
    assert mlx.cache_limit is None


def test_configure_waits_until_mlx_is_loaded(monkeypatch):
    monkeypatch.setenv("KINOKILN_MLX_CACHE_GB", "4")
    monkeypatch.delitem(sys.modules, "mlx.core", raising=False)
    monkeypatch.setattr(memory, "_configured", False)
    memory.configure()
    assert memory._configured is False
    fake = FakeMLX()
    monkeypatch.setitem(sys.modules, "mlx.core", fake)
    memory.configure()
    assert fake.cache_limit == 4_000_000_000


def test_release_clears_the_cache_and_survives_errors(mlx):
    memory.release()
    assert mlx.cleared == 1

    def boom() -> None:
        raise RuntimeError("no metal")

    mlx.clear_cache = boom
    memory.release()  # never raises


def test_release_without_any_ml_library(monkeypatch):
    monkeypatch.delitem(sys.modules, "mlx.core", raising=False)
    monkeypatch.delitem(sys.modules, "torch", raising=False)
    memory.release()
