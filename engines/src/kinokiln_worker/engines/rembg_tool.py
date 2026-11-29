"""Background removal with rembg + BiRefNet (MIT). Runs on CPU via ONNX Runtime.

The default rembg model (bria-rmbg) needs a paid licence for commercial use, so this
engine pins `birefnet-general`. Weights go to ``~/Kinokiln/models/u2net``.
"""

from __future__ import annotations

import os
from pathlib import Path
from typing import Any

from kinokiln_worker.base import Engine, Input, LoadContext, Output, RunContext


def _model_home() -> Path:
    home = Path(os.environ.get("KINOKILN_HOME", Path.home() / "Kinokiln"))
    return home / "models" / "u2net"


class RembgEngine(Engine):
    def __init__(self, manifest: dict[str, Any]) -> None:
        super().__init__(manifest)
        self.model_name = manifest.get("rembg", {}).get("model", "birefnet-general")
        os.environ.setdefault("U2NET_HOME", str(_model_home()))
        self.session = None

    def _weights_present(self) -> bool:
        home = Path(os.environ["U2NET_HOME"])
        # rembg 2.0.6x put weights at <home>/<name>.onnx; newer releases use
        # <home>/models/<name>/<name>.onnx.
        return any(home.rglob(f"{self.model_name}*.onnx"))

    def load(self, ctx: LoadContext) -> None:
        if self._weights_present():
            self._open()

    def _open(self) -> None:
        from rembg import new_session

        self.session = new_session(self.model_name)

    def run(self, task: str, params: dict[str, Any], inputs: list[Input], ctx: RunContext) -> list[Output]:
        if task == "pull":
            ctx.progress(0, 1, f"downloading {self.model_name}")
            Path(os.environ["U2NET_HOME"]).mkdir(parents=True, exist_ok=True)
            self._open()
            return []
        if task != "remove_background":
            raise ValueError(f"{self.id} cannot do {task!r}")
        if self.session is None:
            raise RuntimeError(f"{self.id} is not installed; run engines_pull first")
        init = self.first_input(inputs, "init")
        if init is None:
            raise ValueError("remove_background needs an image")
        from PIL import Image
        from rembg import remove

        ctx.progress(0, 1, "segmenting")
        with Image.open(init.path) as im:
            cut = remove(im.convert("RGB"), session=self.session, post_process_mask=bool(params.get("refine", True)))
        ctx.progress(1, 1, "done")
        out = ctx.output_path("cutout.png")
        cut.save(out)
        return [Output(out, {"model": self.model_name})]
