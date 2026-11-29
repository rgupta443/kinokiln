"""Drive a real worker process over the NDJSON protocol, the way the daemon does."""

from __future__ import annotations

import json
import subprocess
import sys
import time
from pathlib import Path

import pytest
from PIL import Image

ENGINES_DIR = Path(__file__).resolve().parents[1]
FAKE_MANIFEST = ENGINES_DIR / "manifest" / "fake.toml"


class WorkerProc:
    def __init__(self) -> None:
        self.proc = subprocess.Popen(
            [sys.executable, "-m", "kinokiln_worker", "--engine", "fake", "--manifest", str(FAKE_MANIFEST)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            bufsize=1,
        )

    def send(self, **msg) -> None:
        assert self.proc.stdin is not None
        self.proc.stdin.write(json.dumps(msg) + "\n")
        self.proc.stdin.flush()

    def recv(self) -> dict:
        assert self.proc.stdout is not None
        line = self.proc.stdout.readline()
        assert line, f"worker closed stdout; stderr:\n{self.proc.stderr.read() if self.proc.stderr else ''}"
        return json.loads(line)

    def recv_until(self, *types: str) -> tuple[dict, list[dict]]:
        seen = []
        while True:
            msg = self.recv()
            if msg["type"] in types:
                return msg, seen
            seen.append(msg)

    def close(self) -> None:
        if self.proc.poll() is None:
            self.proc.kill()
        self.proc.wait(timeout=5)


@pytest.fixture
def worker():
    w = WorkerProc()
    ready = w.recv()
    assert ready["type"] == "ready", ready
    yield w
    w.close()


def run_msg(job_id: str, out_dir: Path, **params) -> dict:
    base = {"prompt": "a test", "width": 256, "height": 128, "seed": 3, "steps": 4, "step_delay": 0.0}
    base.update(params)
    task = base.pop("task", "t2i")
    inputs = base.pop("inputs", [])
    return {"type": "run", "job_id": job_id, "task": task, "params": base, "inputs": inputs, "out_dir": str(out_dir)}


def test_generate_reports_progress_and_result(worker, tmp_path):
    worker.send(**run_msg("j_1", tmp_path))
    result, seen = worker.recv_until("result", "error")
    assert result["type"] == "result", result
    steps = [m for m in seen if m["type"] == "progress"]
    assert steps and steps[-1]["step"] == steps[-1]["total"] == 4
    out = Path(result["outputs"][0]["path"])
    assert out.parent == tmp_path
    assert Image.open(out).size == (256, 128)
    assert result["outputs"][0]["meta"]["seed"] == 3
    assert result["peak_memory_gb"] > 0


def test_edit_uses_init_image(worker, tmp_path):
    src = tmp_path / "src.png"
    Image.new("RGB", (200, 100), (10, 20, 30)).save(src)
    worker.send(**run_msg("j_2", tmp_path, task="edit", instruction="tint it", inputs=[{"path": str(src), "role": "init"}]))
    result, _ = worker.recv_until("result", "error")
    assert result["type"] == "result", result
    assert Image.open(result["outputs"][0]["path"]).size == (200, 100)


def test_cancel_stops_between_steps_and_worker_keeps_serving(worker, tmp_path):
    worker.send(**run_msg("j_3", tmp_path, steps=200, step_delay=0.02))
    first, _ = worker.recv_until("progress")
    assert first["job_id"] == "j_3"
    worker.send(type="cancel", job_id="j_3")
    msg, _ = worker.recv_until("result", "error")
    assert msg["type"] == "error" and msg["cancelled"] is True
    worker.send(**run_msg("j_4", tmp_path))
    msg, _ = worker.recv_until("result", "error")
    assert msg["type"] == "result"


def test_engine_error_is_reported_not_fatal(worker, tmp_path):
    worker.send(**run_msg("j_5", tmp_path, fail=True))
    msg, _ = worker.recv_until("result", "error")
    assert msg["type"] == "error" and "fake failure" in msg["message"] and not msg["cancelled"]
    worker.send(**run_msg("j_6", tmp_path))
    msg, _ = worker.recv_until("result", "error")
    assert msg["type"] == "result"


def test_exits_when_daemon_goes_away(worker):
    assert worker.proc.stdin is not None
    worker.proc.stdin.close()
    assert worker.proc.wait(timeout=5) == 0


def test_shutdown_message(worker):
    worker.send(type="shutdown")
    assert worker.proc.wait(timeout=5) == 0


def test_stray_prints_do_not_corrupt_the_protocol(tmp_path):
    """Anything printed to stdout by libraries must go to stderr, not the protocol."""
    code = (
        "import os, sys; fd = os.dup(1); os.dup2(2, 1); sys.stdout = sys.stderr;"
        "print('noise from a library');"
        "os.write(fd, b'{\"type\": \"ok\"}\\n')"
    )
    out = subprocess.run([sys.executable, "-c", code], capture_output=True, text=True, timeout=10)
    assert out.stdout.strip() == '{"type": "ok"}'
    assert "noise" in out.stderr


def test_bad_manifest_reports_error():
    p = subprocess.run(
        [sys.executable, "-m", "kinokiln_worker", "--engine", "nope", "--manifest", str(FAKE_MANIFEST)],
        capture_output=True,
        text=True,
        timeout=20,
    )
    assert p.returncode == 1
    msg = json.loads(p.stdout.splitlines()[0])
    assert msg["type"] == "error"
    assert "is for 'fake'" in msg["message"]
