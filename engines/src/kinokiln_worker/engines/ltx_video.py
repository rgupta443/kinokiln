"""LTX-2.3 video (Lightricks) on MLX via dgrauet/ltx-2-mlx: text-to-video and
image-to-video with a synchronized soundtrack, using the distilled two-stage pipeline
(half resolution, 2x latent upscale, full-resolution refine).

Weights (`pull`): only the files the distilled pipeline needs are fetched from the 4-bit
pack (about 20.5 GB of its 60 GB) plus the 4-bit Gemma 3 12B text encoder (8.1 GB), into
local folders under ``~/Kinokiln/models/ltx``. Loading from local folders means the
pipeline never starts a download of its own.

Progress and cancel use the pipeline's per-step hook (``pipeline.stepwise``), which the
upstream project uses for preview decoding; ours only reports the step and is where a
cancel request unwinds the denoising loop.

Manifest ``[ltx]`` table:
    repo = "dgrauet/ltx-2.3-mlx-q4"
    files = [...]             # allow_patterns for the pack
    gemma_repo = "mlx-community/gemma-3-12b-it-4bit"
    low_ram_streaming = false # stream transformer blocks from disk (slower, less memory)
"""

from __future__ import annotations

import os
import threading
import time
from pathlib import Path
from typing import Any

from kinokiln_worker.base import Engine, Input, LoadContext, Output, RunContext


def _models_dir() -> Path:
    return Path(os.environ.get("KINOKILN_HOME", Path.home() / "Kinokiln")) / "models" / "ltx"


def _dir_size(path: Path) -> int:
    total = 0
    for dirpath, _dirs, files in os.walk(path):
        for name in files:
            try:
                total += os.lstat(os.path.join(dirpath, name)).st_size
            except OSError:
                pass
    return total


class _Progress:
    """Stands in for the pipeline's stepwise-preview object: ``bind`` is called once per
    denoising loop and returns that loop's ``on_step`` callback."""

    # Share of the bar for each stage; the rest is VAE decode, audio and encoding.
    SPANS = {1: (0.05, 0.70), 2: (0.70, 0.92)}

    def __init__(self, ctx: RunContext) -> None:
        self.ctx = ctx
        self.started = time.monotonic()

    def bind(self, *, latent_frames, latent_height, latent_width, decoder_block=None,
             patchifier=None, stage=None):  # noqa: ARG002 - signature set by the pipeline
        lo, hi = self.SPANS.get(stage or 1, (0.05, 0.92))
        label = {1: "denoise (half res)", 2: "refine (full res)"}.get(stage or 1, "denoise")

        def on_step(step_idx: int, num_steps: int, video_x0, sigma) -> None:  # noqa: ARG001
            done = (step_idx + 1) / max(num_steps, 1)
            self.ctx.progress(lo + (hi - lo) * done, 1.0, f"{label} {step_idx + 1}/{num_steps}")

        return on_step


class LtxVideoEngine(Engine):
    def __init__(self, manifest: dict[str, Any]) -> None:
        super().__init__(manifest)
        cfg = manifest.get("ltx", {})
        self.repo: str = cfg["repo"]
        self.files: list[str] = list(cfg["files"])
        self.gemma_repo: str = cfg["gemma_repo"]
        self.low_ram_streaming = bool(cfg.get("low_ram_streaming", False))
        self.model_dir = _models_dir() / self.repo.split("/")[-1]
        self.gemma_dir = _models_dir() / self.gemma_repo.split("/")[-1]
        self.pipe = None

    # -- weights -----------------------------------------------------------------------

    def _installed(self) -> bool:
        return (self.model_dir / ".complete").exists() and (self.gemma_dir / ".complete").exists()

    def load(self, ctx: LoadContext) -> None:
        if self._installed():
            self._open()

    def _open(self) -> None:
        # Everything is local from here on; never let the pipeline download on its own.
        os.environ["HF_HUB_OFFLINE"] = "1"
        from ltx_pipelines_mlx import DistilledPipeline

        self.pipe = DistilledPipeline(
            str(self.model_dir),
            gemma_model_id=str(self.gemma_dir),
            low_memory=True,
            low_ram_streaming=self.low_ram_streaming,
        )

    def pull(self, ctx: RunContext) -> list[Output]:
        from huggingface_hub import snapshot_download

        expected = sum(float(w.get("size_gb", 0)) for w in self.manifest.get("weights", [])) * 1e9
        targets = [(self.repo, self.model_dir, self.files), (self.gemma_repo, self.gemma_dir, None)]
        stop = threading.Event()

        def watch() -> None:
            while not stop.wait(2.0):
                got = sum(_dir_size(d) for _, d, _ in targets)
                try:
                    ctx.progress(min(got / max(expected, 1), 0.99) * 100, 100,
                                 f"downloading {got / 1e9:.1f} / {expected / 1e9:.1f} GB")
                except Exception:
                    return  # cancelled; the download below is interrupted by the kill

        watcher = threading.Thread(target=watch, daemon=True, name="download-watch")
        watcher.start()
        try:
            for repo, dest, patterns in targets:
                if (dest / ".complete").exists():
                    continue
                dest.mkdir(parents=True, exist_ok=True)
                snapshot_download(repo, local_dir=str(dest), allow_patterns=patterns)
                (dest / ".complete").write_text(repo + "\n")
        finally:
            stop.set()
            watcher.join(timeout=3)
        self._open()
        return []

    # -- generation --------------------------------------------------------------------

    def run(self, task: str, params: dict[str, Any], inputs: list[Input], ctx: RunContext) -> list[Output]:
        if task == "pull":
            return self.pull(ctx)
        if task not in ("t2v", "i2v"):
            raise ValueError(f"{self.id} cannot do {task!r}")
        if self.pipe is None:
            if not self._installed():
                raise RuntimeError(f"{self.id} is not installed; run engines_pull first")
            self._open()
        pipe = self.pipe

        image = None
        if task == "i2v":
            init = self.first_input(inputs, "init")
            if init is None:
                raise ValueError("image-to-video needs a start image")
            image = str(init.path)

        width, height = int(params["width"]), int(params["height"])
        frames, fps = int(params["frames"]), float(params["fps"])
        seed = int(params["seed"])
        audio = bool(params.get("audio", True))
        pipe.generate_audio = audio
        pipe.stepwise = _Progress(ctx)
        ctx.progress(0.01, 1.0, "encoding prompt")

        out = ctx.output_path(f"ltx-{task}-{seed}.mp4")
        kwargs: dict[str, Any] = {"frame_rate": fps, "seed": seed}
        if image is not None:
            kwargs["image"] = image
        if params.get("stage1_steps"):
            kwargs["stage1_steps"] = int(params["stage1_steps"])
        if params.get("stage2_steps"):
            kwargs["stage2_steps"] = int(params["stage2_steps"])
        started = time.monotonic()
        try:
            pipe.generate_and_save(params["prompt"], str(out), height, width, frames, **kwargs)
        finally:
            pipe.stepwise = None
        ctx.progress(0.99, 1.0, "saving")
        meta = {"seed": seed, "frames": frames, "fps": fps, "audio": audio,
                "generate_s": round(time.monotonic() - started, 1)}
        return [Output(out, meta)]
