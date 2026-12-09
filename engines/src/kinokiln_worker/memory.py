"""Keep a worker's memory footprint close to what its model actually needs.

MLX and PyTorch keep freed GPU buffers in a cache so the next allocation is fast. On Apple
Silicon those buffers are wired unified memory: a worker that has finished a job goes on
holding gigabytes it is not using, and macOS has to compress or swap other apps to make
room. Two measures, applied to every engine by the worker loop:

- ``configure``: cap MLX's buffer cache (``KINOKILN_MLX_CACHE_GB``, set by the daemon), so a
  job's footprint stays near its real peak instead of peak plus everything it ever freed.
- ``release``: after loading and after every job, give cached buffers back to macOS, so an
  idle worker holds its weights and nothing else.

Both only touch libraries the engine has already imported.
"""

from __future__ import annotations

import gc
import os
import sys

_configured = False


def cache_limit_bytes() -> int | None:
    """The MLX cache cap from the environment; None leaves MLX's default in place."""
    raw = os.environ.get("KINOKILN_MLX_CACHE_GB", "").strip()
    if not raw:
        return None
    try:
        gb = float(raw)
    except ValueError:
        return None
    return int(gb * 1e9) if gb >= 0 else None


def configure() -> None:
    """Apply the cache cap once MLX is loaded. Safe to call repeatedly."""
    global _configured
    if _configured:
        return
    mx = sys.modules.get("mlx.core")
    if mx is None:
        return
    _configured = True
    limit = cache_limit_bytes()
    if limit is not None:
        try:
            mx.set_cache_limit(limit)
        except Exception:
            pass


def release() -> None:
    """Return cached buffers to macOS. Cheap (milliseconds) and never raises."""
    gc.collect()
    mx = sys.modules.get("mlx.core")
    if mx is not None:
        try:
            mx.clear_cache()
        except Exception:
            pass
    torch = sys.modules.get("torch")
    if torch is not None:
        try:
            if torch.backends.mps.is_available():
                torch.mps.empty_cache()
        except Exception:
            pass
