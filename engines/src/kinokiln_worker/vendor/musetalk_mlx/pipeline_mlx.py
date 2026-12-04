"""MuseTalk MLX pipeline: single-step latent inpainting of the lower half of a face.

crop 256x256 -> VAE.encode(lower half masked) + VAE.encode(reference) = 8-channel latent
-> UNet(t=0, cross-attention on Whisper audio features) -> VAE.decode -> face.

Trimmed from musetalk-mlx: loads only the published MLX weights, works in RGB, and takes
16 kHz audio as an array (no opencv, librosa or torch).
"""

from __future__ import annotations

import json
from pathlib import Path

import mlx.core as mx
import mlx.nn as nn
import numpy as np

from .config import RESIZED_IMG, UNET_TIMESTEP
from .models.unet import UNet2DConditionModel
from .models.vae import AutoencoderKL
from .whisper.audio2feature import apply_pe, get_whisper_chunk
from .whisper.log_mel import N_SAMPLES, log_mel_spectrogram
from .whisper.whisper_encoder import WhisperEncoder

_NORM_MEAN = 0.5
_NORM_STD = 0.5


def _mask(size: int = RESIZED_IMG) -> np.ndarray:
    m = np.zeros((size, size, 1), dtype=np.float32)
    m[: size // 2] = 1.0  # keep the upper half; the lower half (mouth) is generated
    return m


def _preprocess(faces_rgb: np.ndarray, half_mask: bool) -> mx.array:
    """(B,256,256,3) RGB uint8 -> normalised NCHW float32."""
    x = faces_rgb.astype(np.float32) / 255.0
    if half_mask:
        x = x * _mask(x.shape[1])
    x = (x - _NORM_MEAN) / _NORM_STD
    return mx.array(np.ascontiguousarray(x.transpose(0, 3, 1, 2)))


def _load(model: nn.Module, path: Path) -> None:
    model.load_weights(str(path))
    mx.eval(model.parameters())
    model.eval()


class MuseTalkPipeline:
    def __init__(self, vae, unet, whisper_encoder, scaling_factor: float, dtype) -> None:
        self.vae = vae
        self.unet = unet
        self.whisper_encoder = whisper_encoder
        self.scaling_factor = scaling_factor
        self.dtype = dtype
        # Compiled once per batch shape: about a third faster than eager on Apple Silicon.
        self._encode = mx.compile(lambda x: self.vae.encode(x).mean)
        self._decode = mx.compile(lambda z: self.vae.decode(z))
        self._unet = mx.compile(lambda z, t, a: self.unet(z, t, a))

    @classmethod
    def from_pretrained_mlx(cls, folder: str | Path) -> "MuseTalkPipeline":
        """Load a published MLX variant (mlx-community/MuseTalk-1.5-{fp16,q8,q4})."""
        folder = Path(folder)
        meta = json.loads((folder / "config.json").read_text())
        vae = AutoencoderKL()
        _load(vae, folder / "vae.safetensors")
        unet = UNet2DConditionModel()
        q = meta.get("quantization")
        if q:  # quantized UNet: quantize the module before loading
            nn.quantize(unet, group_size=q["group_size"], bits=q["bits"])
        _load(unet, folder / "unet.safetensors")
        enc = WhisperEncoder()
        _load(enc, folder / "whisper_encoder.safetensors")
        dtype = mx.float16 if meta.get("dtype") == "float16" else mx.bfloat16
        scaling = meta.get("scaling_factor") or vae.scaling_factor
        return cls(vae, unet, enc, scaling, dtype)

    def latents(self, faces_rgb: np.ndarray) -> mx.array:
        """(B,256,256,3) RGB uint8 -> (B,8,32,32): masked target + reference latents."""
        b = faces_rgb.shape[0]
        x = mx.concatenate([_preprocess(faces_rgb, True), _preprocess(faces_rgb, False)])
        z = self._encode(x.astype(self.dtype))
        return self.scaling_factor * mx.concatenate([z[:b], z[b:]], axis=1)

    def decode(self, latents: mx.array) -> np.ndarray:
        """4-channel latents -> (B,256,256,3) RGB uint8."""
        img = self._decode(latents / self.scaling_factor)
        img = mx.clip(img / 2 + 0.5, 0, 1)
        img = np.array(img.transpose(0, 2, 3, 1).astype(mx.float32))
        return (img * 255).round().astype(np.uint8)

    def audio_features(self, wav16k: np.ndarray, fps: float) -> mx.array:
        """16 kHz mono float audio -> per-video-frame cross-attention features (T,50,384)."""
        wav = np.asarray(wav16k, dtype=np.float32)
        segs = [wav[i : i + N_SAMPLES] for i in range(0, max(len(wav), 1), N_SAMPLES)]
        feats = [self.whisper_encoder(log_mel_spectrogram(mx.array(s))) for s in segs]
        stacked = mx.concatenate(feats, axis=1)  # (1, seq, 5, 384)
        return get_whisper_chunk(stacked, len(wav), fps=fps)

    def generate(self, latents: mx.array, audio: mx.array) -> np.ndarray:
        """latents (B,8,32,32), audio (B,50,384) -> mouths regenerated, (B,256,256,3) RGB."""
        audio = apply_pe(audio.astype(self.dtype))
        pred = self._unet(latents.astype(self.dtype), mx.array([UNET_TIMESTEP]), audio)
        mx.eval(pred)
        return self.decode(pred)
