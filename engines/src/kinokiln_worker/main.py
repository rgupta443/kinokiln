"""Worker process entry point: load one engine, then run jobs sent by the daemon."""

from __future__ import annotations

import argparse
import importlib
import json
import os
import queue
import resource
import sys
import threading
import time
import tomllib
import traceback
from pathlib import Path
from typing import Any

from kinokiln_worker import memory
from kinokiln_worker.base import Cancelled, Engine, Input, LoadContext, RunContext
from kinokiln_worker.protocol import Channel


def peak_memory_gb() -> float:
    """Peak memory for the last job: MLX's own counter if MLX is in use, else process RSS."""
    mx = sys.modules.get("mlx.core")
    if mx is not None:
        try:
            return mx.get_peak_memory() / 1e9
        except Exception:
            pass
    # ru_maxrss is in bytes on macOS.
    return resource.getrusage(resource.RUSAGE_SELF).ru_maxrss / 1e9


def reset_peak_memory() -> None:
    mx = sys.modules.get("mlx.core")
    if mx is not None:
        try:
            mx.reset_peak_memory()
        except Exception:
            pass


def load_engine(manifest: dict[str, Any]) -> Engine:
    module_name, _, class_name = manifest["impl"].partition(":")
    cls = getattr(importlib.import_module(module_name), class_name)
    return cls(manifest)


class Worker:
    def __init__(self, engine: Engine, channel: Channel) -> None:
        self.engine = engine
        self.channel = channel
        self.jobs: queue.Queue[dict[str, Any] | None] = queue.Queue()
        self.current_job: str | None = None
        self.cancel = threading.Event()
        self._lock = threading.Lock()

    def read_commands(self) -> None:
        """Reader thread: queue runs, flag cancels. If the daemon goes away (stdin closes),
        exit immediately; there is nobody left to report to."""
        for line in sys.stdin:
            line = line.strip()
            if not line:
                continue
            try:
                msg = json.loads(line)
            except json.JSONDecodeError:
                self.channel.log(f"ignoring malformed command: {line[:200]}", "warn")
                continue
            kind = msg.get("type")
            if kind == "run":
                self.jobs.put(msg)
            elif kind == "cancel":
                with self._lock:
                    if msg.get("job_id") == self.current_job:
                        self.cancel.set()
            elif kind == "shutdown":
                self.jobs.put(None)
                return
        os._exit(0)

    def serve(self) -> None:
        while True:
            msg = self.jobs.get()
            if msg is None:
                return
            self.run_one(msg)

    def run_one(self, msg: dict[str, Any]) -> None:
        job_id = msg["job_id"]
        out_dir = Path(msg["out_dir"])
        out_dir.mkdir(parents=True, exist_ok=True)
        with self._lock:
            self.current_job = job_id
            self.cancel.clear()
        ctx = RunContext(job_id, out_dir, self.channel, self.cancel)
        inputs = [Input(Path(i["path"]), i["role"]) for i in msg.get("inputs", [])]
        memory.configure()  # the engine may only import MLX on its first job
        reset_peak_memory()
        started = time.monotonic()
        try:
            outputs = self.engine.run(msg["task"], msg.get("params", {}), inputs, ctx)
            ctx.check_cancelled()
            self.channel.send(
                "result",
                job_id=job_id,
                outputs=[{"path": str(o.path), "meta": o.meta} for o in outputs],
                run_s=time.monotonic() - started,
                peak_memory_gb=round(peak_memory_gb(), 3),
            )
        except Cancelled:
            self.channel.send("error", job_id=job_id, message="cancelled", cancelled=True)
        except Exception as e:  # report and keep serving
            tb = traceback.format_exc(limit=8)
            print(tb, file=sys.stderr, flush=True)
            self.channel.send(
                "error", job_id=job_id, message=f"{type(e).__name__}: {e}", cancelled=False
            )
        finally:
            with self._lock:
                self.current_job = None
            # An idle worker should hold its weights, not the buffers of the last job.
            memory.release()


def main(proto_fd: int, argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="kinokiln_worker")
    parser.add_argument("--engine", required=True)
    parser.add_argument("--manifest", required=True, type=Path)
    args = parser.parse_args(argv)

    channel = Channel(proto_fd)
    try:
        manifest = tomllib.loads(args.manifest.read_text())
        if manifest.get("id") != args.engine:
            raise ValueError(f"manifest {args.manifest} is for {manifest.get('id')!r}")
        started = time.monotonic()
        engine = load_engine(manifest)
        engine.load(LoadContext(args.engine, manifest, channel))
        memory.configure()
    except Exception as e:
        traceback.print_exc()
        channel.send("error", job_id=None, message=f"{type(e).__name__}: {e}", cancelled=False)
        return 1

    load_s, loaded_gb = time.monotonic() - started, round(peak_memory_gb(), 3)
    memory.release()
    channel.send("ready", load_s=load_s, memory_gb=loaded_gb)
    worker = Worker(engine, channel)
    threading.Thread(target=worker.read_commands, daemon=True, name="commands").start()
    worker.serve()
    try:
        engine.unload()
    except Exception:
        traceback.print_exc()
    return 0

