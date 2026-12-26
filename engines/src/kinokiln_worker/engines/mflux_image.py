"""Image engines on mflux (MLX): Z-Image Turbo, FLUX.2 klein 4B, SeedVR2 upscaling.

Weights: the first `pull` downloads the Hugging Face weights (into ``HF_HOME``, which the
daemon points at ``~/Kinokiln/models/hf``), quantizes them, and saves the quantized model
under ``~/Kinokiln/models/mflux/<engine-id>-q<bits>``. Later loads read that directly,
which is faster and needs far less memory than converting from bf16 each time.

Manifest ``[mflux]`` table:
    variant    = "z_image_turbo" | "flux2_klein_4b" | "seedvr2_3b"
    quantize   = 8
    low_memory = false   # hold each part of the model only while a job needs it

With ``low_memory`` the model is opened for each job (about a second from the saved
copy, whose files stay in the page cache) and mflux's MemorySaver drops the text encoder
once the prompt is encoded and the transformer before the image is decoded, so the parts
are never all in memory together and nothing is held between jobs. Measured on Z-Image
Turbo at 768x768: 10.5-12.2 GB peak instead of 13.9-14.7 GB, 0.5 GB idle instead of
4.8 GB, the same pixels, one to two seconds slower per image.
"""

from __future__ import annotations

import os
import threading
import time
from pathlib import Path
from typing import Any

from kinokiln_worker import memory
from kinokiln_worker.base import Engine, Input, LoadContext, Output, RunContext
from kinokiln_worker.download import drop_original_weights


def kinokiln_home() -> Path:
    return Path(os.environ.get("KINOKILN_HOME", Path.home() / "Kinokiln"))


class _StepReporter:
    """mflux in-loop callback: reports each denoise step and is the cancel point
    (``RunContext.progress`` raises ``Cancelled``, which unwinds out of the loop)."""

    def __init__(self) -> None:
        self.ctx: RunContext | None = None
        self.label = "denoise"

    def call_in_loop(self, t, seed, prompt, latents, config, time_steps) -> None:  # noqa: ARG002
        if self.ctx is not None:
            total = config.num_inference_steps
            self.ctx.progress(t + 1, total, f"{self.label} {t + 1}/{total}")


class _DownloadWatcher:
    """Reports download progress by watching the Hugging Face cache grow, since the
    download happens inside mflux's model constructor."""

    def __init__(self, ctx: RunContext, repos: list[str], expected_gb: float) -> None:
        self.ctx = ctx
        # huggingface_hub 1.x stages data in a shared blob store and the xet cache before
        # files land in the repo folder, so measure growth of the whole HF_HOME.
        self.root = Path(os.environ.get("HF_HOME", Path.home() / ".cache/huggingface"))
        self.expected = max(expected_gb, 0.1) * 1e9
        self.baseline = self._tree_size()
        self.stop = threading.Event()
        self.thread = threading.Thread(target=self._run, daemon=True, name="download-watch")

    def _tree_size(self) -> int:
        total = 0
        for dirpath, _dirs, files in os.walk(self.root):
            for name in files:
                try:
                    total += os.lstat(os.path.join(dirpath, name)).st_size
                except OSError:
                    pass
        return total

    def _run(self) -> None:
        while not self.stop.wait(2.0):
            size = max(0, self._tree_size() - self.baseline)
            done = min(size / self.expected, 0.99)
            try:
                self.ctx.progress(done * 100, 100, f"downloading {size / 1e9:.1f} / {self.expected / 1e9:.1f} GB")
            except Exception:
                return  # cancelled: the main thread will notice too

    def __enter__(self) -> "_DownloadWatcher":
        self.thread.start()
        return self

    def __exit__(self, *exc) -> None:
        self.stop.set()
        self.thread.join(timeout=3)


class MfluxEngine(Engine):
    """Shared plumbing: lazy load from the saved quantized model, pull, LoRA reloads."""

    variant: str = ""

    def __init__(self, manifest: dict[str, Any]) -> None:
        super().__init__(manifest)
        cfg = manifest.get("mflux", {})
        self.variant = cfg.get("variant", self.variant)
        self.bits: int = int(cfg.get("quantize", 8))
        self.low_memory = bool(cfg.get("low_memory", False))
        self.model = None
        self.loaded_loras: tuple = ()
        # Which of the engine's pipelines the open model is (see `pipeline_for`).
        self.pipeline = ""
        self.reporter = _StepReporter()

    # -- weights ---------------------------------------------------------------------

    @property
    def saved_dir(self) -> Path:
        return kinokiln_home() / "models" / "mflux" / f"{self.id}-q{self.bits}"

    def _is_saved(self) -> bool:
        return self.saved_dir.is_dir() and any(self.saved_dir.rglob("*.safetensors"))

    def _model_config(self):
        from mflux.models.common.config.model_config import ModelConfig

        return getattr(ModelConfig, self.variant)()

    def _construct(self, *, from_saved: bool, loras: tuple = ()):
        raise NotImplementedError

    def _attach(self, model) -> None:
        # A model opened inside a job brings MLX in after the worker loop looked for it:
        # without the cache cap the first FLUX.2 edit reached 23.7 GB instead of 10 GB.
        memory.configure()
        model.callbacks.register(self.reporter)
        if self.low_memory:
            from mflux.callbacks.instances.memory_saver import MemorySaver

            # cache_limit_bytes=None: the worker already caps the MLX cache, and a limit
            # here would also switch on VAE tiling, which changes the image.
            model.callbacks.register(MemorySaver(model, keep_transformer=False, cache_limit_bytes=None))
        self.model = model

    def _release(self) -> None:
        """Let go of the model: what MemorySaver left of it is no use to the next job."""
        self.model = None
        self.loaded_loras = ()
        self.pipeline = ""
        _free_mlx()

    def pipeline_for(self, task: str, inputs: list[Input]) -> str:  # noqa: ARG002
        """The pipeline a job needs, for engines whose model comes in more than one
        (FLUX.2 klein). `_construct` builds `self.pipeline`; "" is the default one."""
        return ""

    def load(self, ctx: LoadContext) -> None:
        if self.low_memory:
            return  # opened per job
        if self._is_saved():
            ctx.progress(0, 1, "loading model")
            self._attach(self._construct(from_saved=True))
            ctx.progress(1, 1, "loading model")
        # else: not pulled yet; only a `pull` job can run, and it loads as it goes.

    def ensure_model(self, ctx: RunContext, loras: tuple, pipeline: str = "") -> None:
        if self.model is not None and (loras, pipeline) == (self.loaded_loras, self.pipeline):
            return
        if not self._is_saved():
            raise RuntimeError(f"{self.id} is not installed; run engines_pull first")
        if self.model is not None:
            ctx.log(f"reloading {self.id} with LoRAs {loras}" + (f" as {pipeline}" if pipeline else ""))
            self.model = None
            _free_mlx()
        ctx.progress(0, 1, "loading model" + (" with LoRAs" if loras else ""))
        self.pipeline = pipeline
        self._attach(self._construct(from_saved=True, loras=loras))
        self.loaded_loras = loras

    def pull(self, ctx: RunContext) -> list[Output]:
        if self._is_saved():
            return []
        repos = [w["repo"] for w in self.manifest.get("weights", [])]
        expected = sum(float(w.get("size_gb", 0)) for w in self.manifest.get("weights", []))
        with _DownloadWatcher(ctx, repos, expected):
            model = self._construct_for_pull()
        ctx.progress(99, 100, f"saving {self.bits}-bit model")
        tmp = self.saved_dir.with_name(self.saved_dir.name + ".partial")
        if tmp.exists():
            import shutil

            shutil.rmtree(tmp)
        tmp.parent.mkdir(parents=True, exist_ok=True)
        model.save_model(str(tmp))
        tmp.rename(self.saved_dir)
        # Reload from the saved copy so the in-memory model is exactly what later loads get.
        del model
        _free_mlx()
        for repo in repos:
            drop_original_weights(repo)
        if not self.low_memory:
            ctx.progress(99, 100, "loading saved model")
            self._attach(self._construct(from_saved=True))
        return []

    def _construct_for_pull(self):
        """Download + quantize. Subclasses override when the class used for generation
        cannot save itself."""
        return self._construct(from_saved=False)

    @staticmethod
    def lora_key(params: dict[str, Any]) -> tuple:
        loras = params.get("loras") or []
        return tuple((str(l["path"]), float(l.get("scale", 1.0))) for l in loras)

    def run(self, task: str, params: dict[str, Any], inputs: list[Input], ctx: RunContext) -> list[Output]:
        if task == "pull":
            return self.pull(ctx)
        self.ensure_model(ctx, self.lora_key(params), self.pipeline_for(task, inputs))
        self.reporter.ctx = ctx
        try:
            return self.generate(task, params, inputs, ctx)
        finally:
            self.reporter.ctx = None
            if self.low_memory:
                self._release()

    def generate(self, task: str, params: dict[str, Any], inputs: list[Input], ctx: RunContext) -> list[Output]:
        raise NotImplementedError

    @staticmethod
    def _save(generated, ctx: RunContext, name: str, meta: dict[str, Any]) -> list[Output]:
        out = ctx.output_path(name)
        generated.image.save(out)
        return [Output(out, meta)]


def _free_mlx() -> None:
    import gc

    gc.collect()
    try:
        import mlx.core as mx

        mx.clear_cache()
    except Exception:
        pass


def _lora_kwargs(loras: tuple) -> dict[str, Any]:
    if not loras:
        return {}
    return {"lora_paths": [p for p, _ in loras], "lora_scales": [s for _, s in loras]}


class ZImageTurboEngine(MfluxEngine):
    variant = "z_image_turbo"

    def _construct(self, *, from_saved: bool, loras: tuple = ()):
        from mflux.models.z_image import ZImage

        if from_saved:
            return ZImage(model_path=str(self.saved_dir), model_config=self._model_config(), **_lora_kwargs(loras))
        return ZImage(quantize=self.bits, model_config=self._model_config())

    def generate(self, task, params, inputs, ctx):
        if task != "t2i":
            raise ValueError(f"{self.id} cannot do {task!r}")
        seed = int(params["seed"])
        started = time.monotonic()
        image = self.model.generate_image(
            seed=seed,
            prompt=params["prompt"],
            num_inference_steps=int(params.get("steps", 9)),
            width=int(params["width"]),
            height=int(params["height"]),
        )
        meta = {"seed": seed, "steps": int(params.get("steps", 9)), "quantize": self.bits,
                "denoise_s": round(time.monotonic() - started, 2)}
        return self._save(image, ctx, f"zimage-{seed}.png", meta)


def _shrink(path: str, side: int, out_dir: Path) -> str:
    """A copy of a reference image at most ``side`` px on its long side. Every denoising
    step attends to the references at their own size (up to 1 MP), so a smaller one is
    faster; an image that is already small enough is used as it is."""
    from PIL import Image

    side = max(side, 256)
    with Image.open(path) as im:
        if max(im.size) <= side:
            return path
        small = im.convert("RGB")
        small.thumbnail((side, side), Image.LANCZOS)
    out = Path(out_dir) / f"ref-{Path(path).stem}.png"
    small.save(out)
    return str(out)


class Flux2KleinEngine(MfluxEngine):
    """FLUX.2 klein. With images it runs mflux's edit pipeline, which edits the first and
    uses the rest as references. That pipeline cannot run without an image (it joins the
    latents to image latents that are not there), so plain text-to-image runs mflux's
    text-to-image pipeline instead: the same saved weights, opened as the other class."""

    variant = "flux2_klein_4b"
    TEXT = "text-to-image"

    def pipeline_for(self, task, inputs):
        with_images = task == "edit" or any(i.role in ("init", "reference") for i in inputs)
        return "" if with_images else self.TEXT

    def _construct(self, *, from_saved: bool, loras: tuple = ()):
        from mflux.models.flux2.variants import Flux2Klein, Flux2KleinEdit

        cls = Flux2Klein if self.pipeline == self.TEXT else Flux2KleinEdit
        if from_saved:
            return cls(model_path=str(self.saved_dir), model_config=self._model_config(), **_lora_kwargs(loras))
        return cls(quantize=self.bits, model_config=self._model_config())

    def _construct_for_pull(self):
        # Flux2KleinEdit has no save_model(); the text-to-image class loads the same
        # weights and can save them, and the edit class loads that saved copy.
        from mflux.models.flux2.variants import Flux2Klein

        return Flux2Klein(quantize=self.bits, model_config=self._model_config())

    def generate(self, task, params, inputs, ctx):
        seed = int(params["seed"])
        steps = int(params.get("steps", 4))
        init = self.first_input(inputs, "init")
        refs = [str(i.path) for i in inputs if i.role == "reference"]
        if params.get("reference_side"):
            refs = [_shrink(r, int(params["reference_side"]), ctx.out_dir) for r in refs]
        if task == "edit":
            if init is None:
                raise ValueError("edit needs an init image")
            from PIL import Image

            with Image.open(init.path) as im:
                width, height = _fit_dims(im.width, im.height, int(params.get("max_side", 1536)))
            prompt = params["instruction"]
            image_paths = [str(init.path), *refs]
        elif task == "t2i":
            width, height = int(params["width"]), int(params["height"])
            prompt = params["prompt"]
            image_paths = refs
        else:
            raise ValueError(f"{self.id} cannot do {task!r}")
        started = time.monotonic()
        # The text-to-image pipeline takes no images; ensure_model opened it when there are none.
        images = {"image_paths": image_paths} if self.pipeline != self.TEXT else {}
        image = self.model.generate_image(
            seed=seed,
            prompt=prompt,
            num_inference_steps=steps,
            width=width,
            height=height,
            guidance=float(params.get("guidance", 1.0)),
            **images,
        )
        meta = {"seed": seed, "steps": steps, "quantize": self.bits, "references": len(refs),
                "denoise_s": round(time.monotonic() - started, 2)}
        return self._save(image, ctx, f"klein-{task}-{seed}.png", meta)


class SeedVR2Engine(MfluxEngine):
    variant = "seedvr2_3b"

    def __init__(self, manifest):
        super().__init__(manifest)
        self.reporter.label = "upscale"

    def _construct(self, *, from_saved: bool, loras: tuple = ()):
        from mflux.models.seedvr2.variants.upscale.seedvr2 import SeedVR2

        if from_saved:
            return SeedVR2(model_path=str(self.saved_dir), model_config=self._model_config())
        return SeedVR2(quantize=self.bits, model_config=self._model_config())

    def generate(self, task, params, inputs, ctx):
        if task != "upscale":
            raise ValueError(f"{self.id} cannot do {task!r}")
        from mflux.utils.scale_factor import ScaleFactor

        init = self.first_input(inputs, "init")
        if init is None:
            raise ValueError("upscale needs an image")
        requested = float(params.get("scale", 2.0))
        if not 1.0 < requested <= 4.0:
            raise ValueError("upscale scale must be between 1 and 4")
        from PIL import Image

        with Image.open(init.path) as im:
            src_px = im.width * im.height
        scale = _cap_scale(requested, src_px, int(params.get("max_output_pixels", MAX_UPSCALE_PIXELS)))
        if scale <= 1.0:
            raise ValueError(
                f"the image is already {src_px / 1e6:.1f} MP; SeedVR2 output is capped at "
                f"{MAX_UPSCALE_PIXELS / 1e6:.1f} MP on this machine")
        meta: dict[str, Any] = {"scale": scale}
        if scale < requested:
            meta["scale_requested"] = requested
            meta["note"] = (f"scale reduced from {requested:g}x to {scale:g}x: SeedVR2 output is capped "
                            f"at {MAX_UPSCALE_PIXELS / 1e6:.1f} MP to stay within memory")
            ctx.log(meta["note"])
        seed = int(params.get("seed", 42))
        image = self.model.generate_image(
            seed=seed,
            image_path=str(init.path),
            resolution=ScaleFactor.parse(f"{scale:g}x"),
            softness=float(params.get("softness", 0.0)),
        )
        meta["seed"] = seed
        return self._save(image, ctx, f"upscale-{scale:g}x.png", meta)


# SeedVR2 runs its transformer over the whole latent (only the VAE is tiled): a 2048x2048
# output peaked at 14.7 GB on the M4 Max. Larger outputs need tiled upscaling (not yet).
MAX_UPSCALE_PIXELS = 2048 * 2048


def _cap_scale(requested: float, src_pixels: int, max_pixels: int) -> float:
    """Largest scale <= requested (in 0.25 steps) whose output fits in max_pixels."""
    limit = (max_pixels / max(src_pixels, 1)) ** 0.5
    if requested <= limit:
        return requested
    return int(limit * 4) / 4


def _fit_dims(w: int, h: int, max_side: int, multiple: int = 16) -> tuple[int, int]:
    """Keep the source aspect, cap the long side, round to the model's multiple."""
    scale = min(1.0, max_side / max(w, h))
    return (max(multiple, int(w * scale) // multiple * multiple),
            max(multiple, int(h * scale) // multiple * multiple))
