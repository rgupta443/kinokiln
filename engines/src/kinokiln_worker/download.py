"""Fetching model weights from Hugging Face into folders under ``~/Kinokiln/models``, with
download progress reported to the job. Engines load from those folders afterwards, so
nothing downloads during generation."""

from __future__ import annotations

import os
import threading
from pathlib import Path
from typing import Iterable

from kinokiln_worker.base import RunContext


XET_BUFFERS = {
    "HF_XET_RECONSTRUCTION_DOWNLOAD_BUFFER_SIZE": str(512 * 1024**2),
    "HF_XET_RECONSTRUCTION_DOWNLOAD_BUFFER_PERFILE_SIZE": str(128 * 1024**2),
    "HF_XET_RECONSTRUCTION_DOWNLOAD_BUFFER_LIMIT": str(1024**3),
    "HF_XET_DISABLE_MEMORY_DERIVED_DOWNLOAD_BUFFERS": "1",
}


def models_dir(*parts: str) -> Path:
    return Path(os.environ.get("KINOKILN_HOME", Path.home() / "Kinokiln")).joinpath("models", *parts)


def is_complete(folder: Path) -> bool:
    return (folder / ".complete").exists()


def _dir_size(path: Path) -> int:
    total = 0
    for dirpath, _dirs, files in os.walk(path):
        for name in files:
            try:
                total += os.lstat(os.path.join(dirpath, name)).st_size
            except OSError:
                pass
    return total


def pull_repos(
    ctx: RunContext,
    targets: Iterable[tuple[str, Path, list[str] | None]],
    expected_gb: float,
) -> None:
    """Download each ``(repo, folder, allow_patterns)`` not yet complete, then mark it
    complete. Progress is the bytes on disk against ``expected_gb``."""
    # Read when the downloader is first imported. By default it holds up to 8 GB of a download
    # in memory before writing it out.
    for name, value in XET_BUFFERS.items():
        os.environ.setdefault(name, value)
    from huggingface_hub import snapshot_download

    targets = list(targets)
    expected = max(expected_gb * 1e9, 1.0)
    stop = threading.Event()

    def watch() -> None:
        while not stop.wait(2.0):
            got = sum(_dir_size(d) for _, d, _ in targets if d.exists())
            try:
                ctx.progress(min(got / expected, 0.99) * 100, 100,
                             f"downloading {got / 1e9:.1f} / {expected / 1e9:.1f} GB")
            except Exception:
                return  # cancelled; the worker is killed after the grace period

    watcher = threading.Thread(target=watch, daemon=True, name="download-watch")
    watcher.start()
    try:
        for repo, dest, patterns in targets:
            if is_complete(dest):
                continue
            dest.mkdir(parents=True, exist_ok=True)
            snapshot_download(repo, local_dir=str(dest), allow_patterns=patterns)
            (dest / ".complete").write_text(repo + "\n")
    finally:
        stop.set()
        watcher.join(timeout=3)
