"""LTX-2.3 and LTX-2.5 video (Lightricks) on MLX via dgrauet/ltx-2-mlx: text-to-video and
image-to-video with a synchronized soundtrack, using the distilled two-stage pipeline
(half resolution, 2x latent upscale, full-resolution refine).

With a ``soundtrack`` input the clip is made to that audio instead (the package's
audio-to-video pipeline on the same distilled weights): the audio's latent is frozen in
both stages, so a person in the shot says its words with matching lips, and the output
carries the original waveform, trimmed to the clip.

Weights (`pull`): only the files the distilled pipeline needs are fetched from the 4-bit
pack (about 20.5 GB of its 60 GB) plus the 4-bit Gemma 3 12B text encoder (8.1 GB), into
local folders under ``~/Kinokiln/models/ltx``. The 2.5 pack carries its own text encoder. Loading from local folders means the
pipeline never starts a download of its own.

Progress and cancel use the pipeline's per-step hook (``pipeline.stepwise``), which the
upstream project uses for preview decoding; ours only reports the step and is where a
cancel request unwinds the denoising loop.

Manifest ``[ltx]`` table:
    repo = "dgrauet/ltx-2.3-mlx-q4"
    files = [...]             # allow_patterns for the pack
    gemma_repo = "mlx-community/gemma-3-12b-it-4bit"  # unless the pack has its own
    low_ram_streaming = true  # stream transformer blocks from disk instead of holding them
    decode_budget_gb = 5      # peak the VAE decode plans its tiles for
"""

from __future__ import annotations

import os
import time
from typing import Any

from kinokiln_worker.base import Engine, Input, LoadContext, Output, RunContext
from kinokiln_worker.download import is_complete, models_dir, pull_repos
from kinokiln_worker.video import start_frame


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


def _pipeline_class():
    """The distilled pipeline that also makes clips to a soundtrack.

    The package's audio-to-video subclass shares the distilled weights and, with no
    soundtrack set, generates exactly like its parent; its own ``generate_and_save`` takes
    the audio, so ``generate_plain`` reaches the parent's text/image-to-video one. Imported
    lazily: MLX and the pipelines load only in the worker that needs them.
    """
    from ltx_pipelines_mlx import DistilledPipeline
    from ltx_pipelines_mlx.a2vid_distilled import A2VidDistilledPipeline

    class Pipeline(A2VidDistilledPipeline):
        # Prompts of the clips queued behind this one, encoded in the same pass: loading
        # the text encoder takes seconds and it is freed before every denoise.
        upcoming: tuple[str, ...] = ()

        def _load_text_encoder(self):
            """Encoding loads it when a prompt is not in the cache yet."""

        def _encode_text(self, prompt):
            return encode_cached(self.__dict__.setdefault("_encoded", {}), prompt, self.upcoming,
                                 lambda prompts: encode_in_turn(self.prompt_encoder, prompts))

        def generate_plain(self, prompt, output_path, height, width, num_frames, **kwargs):
            return DistilledPipeline.generate_and_save(self, prompt, output_path, height, width, num_frames,
                                                       **kwargs)

    return Pipeline


#: Encoded prompts kept in a worker (tens of MB each at most).
ENCODED_MAX = 24
#: Prompts taken through the text encoder together. What it hands to the connector is about
#: 0.4 GB a prompt, held while the two swap places.
ENCODE_GROUP = 4


def encode_cached(cache: dict[str, Any], prompt: str, upcoming: tuple[str, ...], encode_all: Any) -> Any:
    """The encoded ``prompt``, remembered in ``cache``. On a miss the ``upcoming`` prompts are
    encoded too, in the same pass (``encode_all(prompts)`` returns one result for each).
    Oldest entries go first when full."""
    if prompt not in cache:
        wanted = dict.fromkeys([prompt, *upcoming][:ENCODED_MAX])
        new = [text for text in wanted if text not in cache]
        cache.update(zip(new, encode_all(new), strict=True))
        for old in [k for k in cache if k not in wanted][: max(0, len(cache) - ENCODED_MAX)]:
            del cache[old]
    return cache[prompt]


def encode_in_turn(encoder: Any, prompts: list[str]) -> list[Any]:
    """Encode prompts with Gemma (8 GB) and the connector (6.3 GB) in memory one after the
    other. The package's ``PromptEncoder`` loads both before it starts, which made reading
    the prompt the most memory-hungry part of a clip."""
    max_length = int(os.environ.get("LTX2_GEMMA_MAX_LENGTH", "1024"))
    # ``load`` fills in whichever half is None, so a stand-in keeps the other half out.
    absent = object()
    results = []
    try:
        for i in range(0, len(prompts), ENCODE_GROUP):
            encoder._feature_extractor = absent
            encoder.load()
            states = [_computed(encoder._text_encoder.encode_all_layers(p, max_length=max_length))
                      for p in prompts[i : i + ENCODE_GROUP]]
            encoder.free()
            encoder._text_encoder = absent
            encoder.load()
            while states:
                layers, mask = states.pop(0)
                results.append(_computed(encoder._feature_extractor(layers, attention_mask=mask)))
                del layers, mask
            encoder.free()
    finally:
        encoder.free()
    return results


def _computed(arrays: Any) -> Any:
    """Compute now, one prompt at a time, instead of holding it in a lazy graph (which would
    also keep the model that made it alive)."""
    import sys

    mx = sys.modules.get("mlx.core")
    if mx is not None:
        mx.eval(arrays)
    return arrays


class LtxVideoEngine(Engine):
    def __init__(self, manifest: dict[str, Any]) -> None:
        super().__init__(manifest)
        cfg = manifest.get("ltx", {})
        self.repo: str = cfg["repo"]
        self.files: list[str] = list(cfg["files"])
        self.gemma_repo: str | None = cfg.get("gemma_repo")
        self.low_ram_streaming = bool(cfg.get("low_ram_streaming", False))
        self.decode_budget_gb = cfg.get("decode_budget_gb")
        self.model_dir = models_dir("ltx", self.repo.split("/")[-1])
        self.gemma_dir = models_dir("ltx", self.gemma_repo.split("/")[-1]) if self.gemma_repo else self.model_dir
        self.pipe = None

    # -- weights -----------------------------------------------------------------------

    def _installed(self) -> bool:
        return is_complete(self.model_dir) and is_complete(self.gemma_dir)

    def load(self, ctx: LoadContext) -> None:
        if self._installed():
            self._open()

    def _open(self) -> None:
        # Everything is local from here on; never let the pipeline download on its own.
        os.environ["HF_HUB_OFFLINE"] = "1"
        if self.decode_budget_gb:
            os.environ.setdefault("LTX2_VAE_DECODE_BUDGET_GB", str(self.decode_budget_gb))
        self.pipe = _pipeline_class()(
            str(self.model_dir),
            gemma_model_id=str(self.gemma_dir),
            low_memory=True,
            low_ram_streaming=self.low_ram_streaming,
        )

    def pull(self, ctx: RunContext) -> list[Output]:
        expected = sum(float(w.get("size_gb", 0)) for w in self.manifest.get("weights", []))
        targets = [(self.repo, self.model_dir, self.files)]
        if self.gemma_repo:
            targets.append((self.gemma_repo, self.gemma_dir, None))
        pull_repos(ctx, targets, expected)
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
            image = str(start_frame(init.path, ctx.out_dir))

        width, height = int(params["width"]), int(params["height"])
        frames, fps = int(params["frames"]), float(params["fps"])
        seed = int(params["seed"])
        soundtrack = self.first_input(inputs, "soundtrack")
        audio = soundtrack is not None or bool(params.get("audio", True))
        pipe.generate_audio = audio
        pipe.stepwise = _Progress(ctx)
        pipe.upcoming = tuple(params.get("_upcoming_prompts") or ())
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
            if soundtrack is not None:
                start = float(params.get("soundtrack_in_s", 0.0))
                pipe.generate_and_save(params["prompt"], str(out), audio_path=str(soundtrack.path), height=height,
                                       width=width, num_frames=frames, audio_start_time=start, **kwargs)
            else:
                pipe.generate_plain(params["prompt"], str(out), height, width, frames, **kwargs)
        finally:
            pipe.stepwise = None
        ctx.progress(0.99, 1.0, "saving")
        meta = {"seed": seed, "frames": frames, "fps": fps, "audio": audio,
                "generate_s": round(time.monotonic() - started, 1)}
        if soundtrack is not None:
            meta["soundtrack_in_s"] = params.get("soundtrack_in_s", 0.0)
            meta["soundtrack_out_s"] = params.get("soundtrack_out_s")
        return [Output(out, meta)]
