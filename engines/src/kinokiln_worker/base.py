"""The engine interface every model integration implements."""

from __future__ import annotations

import threading
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

from kinokiln_worker.protocol import Channel


class Cancelled(Exception):
    """Raised from :meth:`RunContext.progress` when the daemon asked to cancel the job."""


@dataclass
class Input:
    path: Path
    role: str  # "init", "reference", "mask", ...


@dataclass
class Output:
    path: Path
    meta: dict[str, Any] = field(default_factory=dict)


@dataclass
class LoadContext:
    engine_id: str
    manifest: dict[str, Any]
    channel: Channel

    def progress(self, step: float, total: float, stage: str = "loading model") -> None:
        self.channel.send("progress", job_id=None, step=step, total=total, stage=stage)


class RunContext:
    """Handed to :meth:`Engine.run`. Call :meth:`progress` between steps: it reports
    progress and raises :class:`Cancelled` if the job was cancelled."""

    def __init__(self, job_id: str, out_dir: Path, channel: Channel, cancel: threading.Event):
        self.job_id = job_id
        self.out_dir = out_dir
        self._channel = channel
        self._cancel = cancel
        self._last_sent = 0.0

    @property
    def cancelled(self) -> bool:
        return self._cancel.is_set()

    def check_cancelled(self) -> None:
        if self._cancel.is_set():
            raise Cancelled()

    def progress(self, step: float, total: float, stage: str | None = None) -> None:
        self.check_cancelled()
        now = time.monotonic()
        # Throttle to ~10 messages/s, but always send the final step.
        if step >= total or now - self._last_sent >= 0.1:
            self._last_sent = now
            self._channel.send(
                "progress", job_id=self.job_id, step=step, total=total, stage=stage
            )

    def log(self, message: str) -> None:
        self._channel.log(message)

    def output_path(self, name: str) -> Path:
        return self.out_dir / name


class Engine:
    """Base class for engines. One instance per worker process.

    Subclasses load weights in :meth:`load` (called once, before any job) and generate in
    :meth:`run`. Memory is reclaimed by the daemon ending the process, so :meth:`unload`
    is best effort.
    """

    def __init__(self, manifest: dict[str, Any]) -> None:
        self.manifest = manifest
        self.id: str = manifest["id"]

    def load(self, ctx: LoadContext) -> None:  # pragma: no cover - trivial default
        pass

    def run(
        self,
        task: str,
        params: dict[str, Any],
        inputs: list[Input],
        ctx: RunContext,
    ) -> list[Output]:
        raise NotImplementedError

    def unload(self) -> None:  # pragma: no cover - trivial default
        pass

    @staticmethod
    def first_input(inputs: list[Input], role: str) -> Input | None:
        return next((i for i in inputs if i.role == role), None)
