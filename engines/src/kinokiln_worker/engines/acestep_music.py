"""ACE-Step 1.5 (ACE Studio and StepFun, MIT) music: instrumentals and songs with sung
lyrics, 10 s to several minutes, 48 kHz stereo.

Runs in its own environment (``engines/envs/acestep``) because ACE-Step pins
transformers 4.x. On Apple Silicon the diffusion transformer runs on MLX and the 5 Hz
language model (which plans structure, tempo and key before the audio is drawn) uses the
MLX backend; the rest is PyTorch on the GPU (MPS).

ACE-Step on its own needs 27 GB: it widens the 16-bit weights to 32 bits, keeps two copies
of the diffusion decoder (the PyTorch one only as a fallback for an MLX failure) and holds
every part from start to end. Here each part is in memory only while it works:

1. the language model writes the plan, and its weights go;
2. the PyTorch encoders read the prompt and the plan, and go;
3. the MLX decoder draws the music, and goes. It is read from disk only now and keeps the
   weights at the 16 bits they ship with; the arithmetic stays 32-bit, because the inputs are;
4. the VAE turns the result into sound a layer at a time.

If a generation ever fails this way, it is retried the way ACE-Step does it.

Weights: ``ACE-Step/Ace-Step1.5`` (turbo DiT, VAE, Qwen3 text embedder, 1.7B LM, about
10 GB) in ``~/Kinokiln/models/acestep/checkpoints``.
"""

from __future__ import annotations

import contextlib
import functools
import json
import os
import shutil
import time
from pathlib import Path
from types import SimpleNamespace
from typing import Any, Callable, Iterator

from kinokiln_worker import memory
from kinokiln_worker.audio import fit_length, trim_trailing_silence
from kinokiln_worker.base import Engine, Input, LoadContext, Output, RunContext
from kinokiln_worker.download import is_complete, models_dir, pull_repos


def _checkpoints() -> Path:
    return models_dir("acestep", "checkpoints")


#: Latent frames (25 a second) the VAE decodes at once, 64 of them overlap on each side.
VAE_CHUNK = 256


def _read_mlx_decoder(model_dir: Path, config: Any) -> Any:
    """The MLX decoder, read from the checkpoint a tensor at a time in the 16 bits it is stored
    in. ACE-Step's converter names and lays out the tensors; on its own it takes the whole
    PyTorch decoder and widens it to 32 bits."""
    import mlx.core as mx
    from acestep.models.mlx.dit_convert import convert_decoder_weights
    from acestep.models.mlx.dit_model import MLXDiTDecoder
    from safetensors import safe_open

    prefix = "decoder."
    weights = []
    for file in sorted(model_dir.glob("*.safetensors")):
        with safe_open(str(file), framework="pt") as tensors:
            for name in tensors.keys():
                if not name.startswith(prefix):
                    continue
                one = {name[len(prefix):]: tensors.get_tensor(name)}
                stub = SimpleNamespace(decoder=SimpleNamespace(state_dict=lambda one=one: one))
                for key, value in convert_decoder_weights(stub):
                    value = value.astype(mx.bfloat16)
                    mx.eval(value)
                    weights.append((key, value))
    decoder = MLXDiTDecoder.from_config(config)
    decoder.load_weights(weights)
    decoder.materialize_static_buffers()
    return decoder


@contextlib.contextmanager
def _without_decoder(auto_model: Any) -> Iterator[None]:
    """Have ``auto_model.from_pretrained`` load ACE-Step's model without its diffusion decoder,
    which is two thirds of it. The encoders load exactly as they otherwise would."""
    original = auto_model.from_pretrained

    def from_pretrained(path: str, **kwargs: Any) -> Any:
        model = original(path, num_hidden_layers=0, **kwargs)
        model.decoder = None
        stored = json.loads((Path(path) / "config.json").read_text())
        model.config.num_hidden_layers = stored["num_hidden_layers"]
        return model

    auto_model.from_pretrained = from_pretrained
    try:
        yield
    finally:
        auto_model.from_pretrained = original


def _decode_by_layer(vae: Any, latents: Any) -> Any:
    """``vae.decode``, computing each layer before starting the next. Left to build the whole
    graph, MLX keeps many of its (large) activations alive at once."""
    import mlx.core as mx

    def done(x: Any) -> Any:
        mx.eval(x)
        return x

    decoder = vae.decoder
    x = done(decoder.conv1(latents))
    for block in decoder.block:
        x = done(block.conv_t1(block.snake1(x)))
        for unit in (block.res_unit1, block.res_unit2, block.res_unit3):
            x = done(unit(x))
    return done(decoder.conv2(decoder.snake1(x)))


def _handler_class():
    """ACE-Step's handler, with each part in memory only while it works. Imported lazily:
    PyTorch loads only in the worker that needs it."""
    import transformers
    from acestep.handler import AceStepHandler

    class Handler(AceStepHandler):
        def __init__(self, before_generate: Callable[[], None]) -> None:
            super().__init__()
            self.mlx_vae_chunk_size = VAE_CHUNK
            self.before_generate = before_generate

        # ACE-Step calls this once the plan is written: the moment to swap the language model
        # for this one. ``wraps`` keeps the signature, which it reads to choose arguments.
        @functools.wraps(AceStepHandler.generate_music)
        def generate_music(self, *args: Any, **kwargs: Any) -> Any:
            self.before_generate()
            return super().generate_music(*args, **kwargs)

    class FrugalHandler(Handler):
        def _load_main_model_from_checkpoint(self, *, model_checkpoint_path: str, **kwargs: Any) -> str:
            self.model_dir = Path(model_checkpoint_path)
            with _without_decoder(transformers.AutoModel):
                return super()._load_main_model_from_checkpoint(
                    model_checkpoint_path=model_checkpoint_path, **kwargs)

        def _load_vae_model(self, *, device: str, **kwargs: Any) -> str:
            # The MLX copy does the work and this one is only asked for its dtype. On the GPU it
            # would keep the memory it shares with the encoders from going back to macOS.
            path = super()._load_vae_model(device="cpu", **kwargs)
            self.vae = self.vae.to(self._get_vae_dtype(device))
            return path

        def _init_mlx_dit(self, compile_model: bool = False) -> bool:
            self.mlx_decoder = "read when the prompt is encoded"  # not None: use MLX
            self.use_mlx_dit, self.mlx_dit_compiled = True, compile_model
            return True

        def _mlx_run_diffusion(self, *args: Any, **kwargs: Any) -> Any:
            self.text_encoder = None
            self.model.encoder = self.model.tokenizer = self.model.detokenizer = None
            memory.release()
            self.mlx_decoder = _read_mlx_decoder(self.model_dir, self.config)
            try:
                return super()._mlx_run_diffusion(*args, **kwargs)
            finally:
                self.mlx_decoder = None
                memory.release()

        def _resolve_mlx_decode_fn(self) -> Any:
            return functools.partial(_decode_by_layer, self.mlx_vae)

    return FrugalHandler, Handler


class AceStepEngine(Engine):
    def __init__(self, manifest: dict[str, Any]) -> None:
        super().__init__(manifest)
        cfg = manifest.get("acestep", {})
        self.repo: str = cfg.get("repo", "ACE-Step/Ace-Step1.5")
        self.dit_model: str = cfg.get("dit", "acestep-v15-turbo")
        self.lm_model: str = cfg.get("lm", "acestep-5Hz-lm-1.7B")
        self.llm = None

    def load(self, ctx: LoadContext) -> None:
        if is_complete(_checkpoints()):
            self._open_planner(ctx)

    def _open_planner(self, ctx: LoadContext | RunContext) -> None:
        """Load the language model. Its tokenizer, which takes most of the time, is kept."""
        if self.llm is not None:
            if self.llm._mlx_model is None:
                ctx.progress(0.01, 1.0, "loading the song planner")
                ok, msg = self.llm._load_mlx_model(str(_checkpoints() / self.lm_model))
                if not ok:
                    raise RuntimeError(f"ACE-Step language model failed to load: {msg}")
            return
        # Everything is local; ACE-Step must not try to fetch or "sync" from the network.
        os.environ["ACESTEP_CHECKPOINTS_DIR"] = str(_checkpoints())
        os.environ.setdefault("ACESTEP_LM_BACKEND", "mlx")
        os.environ["HF_HUB_OFFLINE"] = "1"
        from acestep.llm_inference import LLMHandler

        ctx.progress(0.01, 1.0, "loading the song planner")
        llm = LLMHandler()
        msg, ok = llm.initialize(
            checkpoint_dir=str(_checkpoints()),
            lm_model_path=self.lm_model,
            backend="mlx",
            device="mps",
        )
        if not ok:
            raise RuntimeError(f"ACE-Step language model failed to load: {msg}")
        self.llm = llm

    def _open_music_model(self, dit: Any, ctx: RunContext) -> None:
        """Load the music model into ``dit``, in place of the language model."""
        self.llm._mlx_model = None
        memory.release()
        ctx.progress(0.4, 1.0, "loading the music model")
        msg, ok = dit.initialize_service(
            project_root=str(_checkpoints().parent),
            config_path=self.dit_model,
            device="mps",
            use_mlx_dit=True,
        )
        if not ok:
            raise RuntimeError(f"ACE-Step DiT failed to load: {msg}")
        memory.release()

    def _generate(self, ctx: RunContext, gp: Any, cfg: Any, save_dir: Path, progress: Any,
                  frugal: bool = True) -> Any:
        import mlx.core as mx
        from acestep.inference import generate_music

        self._open_planner(ctx)
        ctx.progress(0.02, 1.0, "planning the song")
        mx.random.seed(gp.seed)  # the planner draws from MLX's global generator
        handler = _handler_class()[0 if frugal else 1]
        dit = handler(lambda: self._open_music_model(dit, ctx))
        return generate_music(dit, self.llm, gp, cfg, save_dir=str(save_dir), progress=progress)

    def run(self, task: str, params: dict[str, Any], inputs: list[Input], ctx: RunContext) -> list[Output]:
        if task == "pull":
            expected = sum(float(w.get("size_gb", 0)) for w in self.manifest.get("weights", []))
            pull_repos(ctx, [(self.repo, _checkpoints(), None)], expected)
            self._open_planner(ctx)
            return []
        if task != "music":
            raise ValueError(f"{self.id} cannot do {task!r}")
        if self.llm is None and not is_complete(_checkpoints()):
            raise RuntimeError(f"{self.id} is not installed; run engines_pull first")
        from acestep.inference import GenerationConfig, GenerationParams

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
        failure = None
        try:
            result = self._generate(ctx, gp, cfg, save_dir, progress)
            if not result.success or not result.audios:
                failure = result.error or result.status_message
        except Exception as e:
            failure = f"{type(e).__name__}: {e}"
        ctx.check_cancelled()  # ACE-Step may have caught the cancel and returned an error
        if failure is not None:
            ctx.log(f"generation failed ({failure}); retrying the way ACE-Step does it")
            memory.release()
            result = self._generate(ctx, gp, cfg, save_dir, progress, frugal=False)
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
