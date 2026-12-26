"""Fetching model weights from Hugging Face into folders under ``~/Kinokiln/models``, with
download progress reported to the job. Engines load from those folders afterwards, so
nothing downloads during generation."""

from __future__ import annotations

import os
import threading
from pathlib import Path
from typing import Iterable

from kinokiln_worker.base import RunContext


# By default the downloader holds up to 8 GB in memory before writing it out. It reads these
# when it is first imported, so they are set as soon as an engine imports this module.
XET_BUFFERS = {
    "HF_XET_RECONSTRUCTION_DOWNLOAD_BUFFER_SIZE": str(512 * 1024**2),
    "HF_XET_RECONSTRUCTION_DOWNLOAD_BUFFER_PERFILE_SIZE": str(128 * 1024**2),
    "HF_XET_RECONSTRUCTION_DOWNLOAD_BUFFER_LIMIT": str(1024**3),
    "HF_XET_DISABLE_MEMORY_DERIVED_DOWNLOAD_BUFFERS": "1",
}
for _name, _value in XET_BUFFERS.items():
    os.environ.setdefault(_name, _value)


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


def drop_original_weights(repo: str) -> int:
    """Delete the downloaded weight files of ``repo`` from the Hugging Face cache, once a
    converted copy is saved, and return the bytes freed. The small files (tokenizer,
    configuration) stay: engines may still read them there."""
    hub = Path(os.environ.get("HF_HOME", models_dir("hf"))) / "hub"
    folder = hub / f"models--{repo.replace('/', '--')}"
    freed = 0
    for link in list(folder.glob("snapshots/**/*.safetensors")):
        blob = link.resolve()
        # snapshots/x/file -> <repo>/blobs/<hash>, which newer versions of huggingface_hub
        # link on to <hub>/blobs/<hash>, shared by every repo with the same file.
        step = link
        while step.is_symlink():
            target = step.parent / os.readlink(step)
            step.unlink()
            step = Path(os.path.normpath(target))
        shared = any(other.resolve() == blob for other in hub.glob(f"models--*/blobs/{blob.name}"))
        if blob.exists() and hub.resolve() in blob.parents and not (shared and blob.parent.parent == hub.resolve()):
            freed += blob.stat().st_size
            blob.unlink()
    return freed
