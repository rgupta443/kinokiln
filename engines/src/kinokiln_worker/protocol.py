"""NDJSON messages between the daemon and a worker.

Daemon -> worker (stdin):
    {"type": "run", "job_id", "task", "params", "inputs": [{"path", "role"}], "out_dir"}
    {"type": "cancel", "job_id"}
    {"type": "shutdown"}

Worker -> daemon (the original stdout):
    {"type": "ready", "load_s", "memory_gb"}
    {"type": "progress", "job_id" | null, "step", "total", "stage"}
    {"type": "result", "job_id", "outputs": [{"path", "meta"}], "run_s", "peak_memory_gb"}
    {"type": "error", "job_id" | null, "message", "cancelled"}
    {"type": "log", "level", "message"}
"""

from __future__ import annotations

import json
import os
import threading
from typing import Any


class Channel:
    """Thread-safe writer of protocol messages to a file descriptor."""

    def __init__(self, fd: int) -> None:
        self._file = os.fdopen(fd, "w", buffering=1, encoding="utf-8")
        self._lock = threading.Lock()

    def send(self, msg_type: str, **fields: Any) -> None:
        line = json.dumps({"type": msg_type, **fields}, default=str)
        with self._lock:
            self._file.write(line + "\n")
            self._file.flush()

    def log(self, message: str, level: str = "info") -> None:
        self.send("log", level=level, message=message)
