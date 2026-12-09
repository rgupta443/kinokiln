"""ACE-Step 1.5 (ACE Studio and StepFun, MIT) music: instrumentals and songs with sung
lyrics, 10 s to several minutes, 48 kHz stereo.

Runs in its own environment (``engines/envs/acestep``) because ACE-Step pins
transformers 4.x. On Apple Silicon the diffusion transformer runs on MLX and the 5 Hz
language model (which plans structure, tempo and key before the audio is drawn) uses the
MLX backend; the rest is PyTorch on the GPU (MPS).

ACE-Step loads the whole PyTorch model and then builds the MLX decoder from it, leaving
two copies of the decoder on the GPU. The PyTorch one (6.3 GB) is only its fallback for an
MLX failure, so it is dropped after loading; if a generation ever fails without it, the
model is reloaded with it and the job retried.

Weights: ``ACE-Step/Ace-Step1.5`` (turbo DiT, VAE, Qwen3 text embedder, 1.7B LM, about
10 GB) in ``~/Kinokiln/models/acestep/checkpoints``.
"""

from __future__ import annotations

import gc
import os
import shutil
import time
from pathlib import Path
from typing import Any

from kinokiln_worker import memory
from kinokiln_worker.audio import fit_length, trim_trailing_silence
from kinokiln_worker.base import Engine, Input, LoadContext, Output, RunContext
from kinokiln_worker.download import is_complete, models_dir, pull_repos


def _checkpoints() -> Path:
    return models_dir("acestep", "checkpoints")


def _drop_torch_decoder(dit: Any) -> bool:
    """Free the PyTorch decoder when the MLX one is doing the work. True if it was dropped."""
    if not getattr(dit, "use_mlx_dit", False) or getattr(dit, "mlx_decoder", None) is None:
        return False
    model = getattr(dit, "model", None)
    if getattr(model, "decoder", None) is None:
        return False
    model.decoder = None
    gc.collect()
    memory.release()
    return True


class AceStepEngine(Engine):
    def __init__(self, manifest: dict[str, Any]) -> None:
        super().__init__(manifest)
        cfg = manifest.get("acestep", {})
        self.repo: str = cfg.get("repo", "ACE-Step/Ace-Step1.5")
        self.dit_model: str = cfg.get("dit", "acestep-v15-turbo")
        self.lm_model: str = cfg.get("lm", "acestep-5Hz-lm-1.7B")
        self.dit = None
        self.llm = None
        # True while the PyTorch copy of the decoder has been dropped.
        self.trimmed = False

    def load(self, ctx: LoadContext) -> None:
        if is_complete(_checkpoints()):
            self._open(ctx)

    def _open(self, ctx: LoadContext | RunContext | None = None, keep_torch_decoder: bool = False) -> None:
        # Everything is local; ACE-Step must not try to fetch or "sync" from the network.
        os.environ["ACESTEP_CHECKPOINTS_DIR"] = str(_checkpoints())
        os.environ.setdefault("ACESTEP_LM_BACKEND", "mlx")
        os.environ["HF_HUB_OFFLINE"] = "1"
        from acestep.handler import AceStepHandler
        from acestep.llm_inference import LLMHandler

        if ctx is not None:
            ctx.progress(0.1, 1.0, "loading the music model")
        dit = AceStepHandler()
        msg, ok = dit.initialize_service(
            project_root=str(_checkpoints().parent),
            config_path=self.dit_model,
            device="mps",
            use_mlx_dit=True,
        )
        if not ok:
            raise RuntimeError(f"ACE-Step DiT failed to load: {msg}")
        if ctx is not None:
            ctx.progress(0.6, 1.0, "loading the song planner")
        llm = LLMHandler()
        msg, ok = llm.initialize(
            checkpoint_dir=str(_checkpoints()),
            lm_model_path=self.lm_model,
            backend="mlx",
            device="mps",
        )
        if not ok:
            raise RuntimeError(f"ACE-Step language model failed to load: {msg}")
        self.trimmed = not keep_torch_decoder and _drop_torch_decoder(dit)
        self.dit, self.llm = dit, llm

    def _reopen_with_torch_decoder(self, ctx: RunContext) -> None:
        self.dit = self.llm = None
        memory.release()
        self._open(ctx, keep_torch_decoder=True)

    def run(self, task: str, params: dict[str, Any], inputs: list[Input], ctx: RunContext) -> list[Output]:
        if task == "pull":
            expected = sum(float(w.get("size_gb", 0)) for w in self.manifest.get("weights", []))
            pull_repos(ctx, [(self.repo, _checkpoints(), None)], expected)
            self._open(ctx)
            return []
        if task != "music":
            raise ValueError(f"{self.id} cannot do {task!r}")
        if self.dit is None:
            if not is_complete(_checkpoints()):
                raise RuntimeError(f"{self.id} is not installed; run engines_pull first")
            self._open(ctx)
        from acestep.inference import GenerationConfig, GenerationParams, generate_music

        seed = int(params.get("seed", 0))
        wanted = float(params["duration_s"])
        # The song planner writes a piece that ends early (measured: at 75-98% of the
        # requested length) and pads the rest with silence. For an exact length, ask for
        # about a third more, then trim the silence and fade out on time.
        exact = params.get("fit", "exact") != "natural"
        asked = min(wanted * 1.35 + 2.0, 300.0) if exact else wanted
        lyrics = str(params.get("lyrics") or "").strip()
        instrumental = bool(params.get("instrumental", not lyrics))
        gp = GenerationParams(
            caption=str(params["prompt"]),
            lyrics=lyrics if not instrumental else "[Instrumental]",
            instrumental=instrumental,
            duration=asked,
            bpm=int(params["bpm"]) if params.get("bpm") else None,
            keyscale=str(params.get("key") or ""),
            timesignature=str(params.get("time_signature") or ""),
            vocal_language=str(params.get("vocal_language") or "unknown"),
            inference_steps=int(params.get("steps") or 8),
            shift=float(params.get("shift", 3.0)),
            seed=seed,
            thinking=bool(params.get("thinking", True)),
        )
        cfg = GenerationConfig(batch_size=1, use_random_seed=False, seeds=[seed], audio_format="wav")

        def progress(value: float, desc: str | None = None, **_kw: Any) -> None:
            ctx.progress(min(max(float(value), 0.0), 0.98), 1.0, desc or "composing")

        save_dir = ctx.output_path("acestep")
        save_dir.mkdir(exist_ok=True)
        started = time.monotonic()
        ctx.progress(0.02, 1.0, "planning the song")

        def generate():
            return generate_music(self.dit, self.llm, gp, cfg, save_dir=str(save_dir), progress=progress)

        try:
            result = generate()
        except Exception as e:
            if not self.trimmed or ctx.cancelled:
                raise
            result = None
            ctx.log(f"generation failed without the PyTorch decoder ({type(e).__name__}: {e})")
        ctx.check_cancelled()  # ACE-Step may have caught the cancel and returned an error
        if self.trimmed and (result is None or not result.success or not result.audios):
            # The MLX decoder failed and its PyTorch fallback is gone: bring it back.
            ctx.log("reloading ACE-Step with the PyTorch decoder and retrying")
            self._reopen_with_torch_decoder(ctx)
            result = generate()
            ctx.check_cancelled()
        if not result.success or not result.audios:
            raise RuntimeError(f"ACE-Step failed: {result.error or result.status_message}")

        audio = result.audios[0]
        src = Path(audio["path"])
        out = ctx.output_path(f"music-{seed}{src.suffix or '.wav'}")
        shutil.move(str(src), out)
        shutil.rmtree(save_dir, ignore_errors=True)
        used = audio.get("params") or {}
        meta: dict[str, Any] = {
            "seed": seed,
            "instrumental": instrumental,
            "generate_s": round(time.monotonic() - started, 1),
        }
        if out.suffix == ".wav":
            cut = trim_trailing_silence(out)
            if cut:
                meta["trimmed_end_silence_s"] = cut
            meta.update(fit_length(out, wanted) if exact else fit_length(out, 1e9))
            meta["fit"] = "exact" if exact else "natural"
        # What the planner settled on when the request left it open.
        for src_key, dst in (("bpm", "bpm"), ("keyscale", "key"), ("timesignature", "time_signature"),
                             ("cot_bpm", "bpm"), ("cot_keyscale", "key"), ("cot_caption", "planned_caption")):
            v = used.get(src_key)
            if v not in (None, "", -1) and dst not in meta:
                meta[dst] = v
        return [Output(out, meta)]
