"""A model-free engine that draws a labelled test pattern with stepped progress.

It exercises the whole pipeline (queue, worker protocol, progress, cancel, ingest,
previews, gallery) in milliseconds and without downloading any weights.
"""

from __future__ import annotations

import random
import textwrap
import time
from typing import Any

from PIL import Image, ImageDraw, ImageFont, ImageOps

from kinokiln_worker.base import Engine, Input, Output, RunContext


class FakeEngine(Engine):
    def run(
        self, task: str, params: dict[str, Any], inputs: list[Input], ctx: RunContext
    ) -> list[Output]:
        steps = int(params.get("steps", 8))
        delay = float(params.get("step_delay", 0.1))
        seed = int(params.get("seed", 0))
        if params.get("fail"):
            raise RuntimeError("fake failure requested")

        if task == "t2i":
            width, height = int(params["width"]), int(params["height"])
            image = self._pattern(width, height, seed)
            text = params.get("prompt", "")
        elif task == "edit":
            init = self.first_input(inputs, "init")
            if init is None:
                raise ValueError("edit needs an init image")
            image = ImageOps.exif_transpose(Image.open(init.path)).convert("RGB")
            tint = self._pattern(image.width, image.height, seed)
            image = Image.blend(image, tint, 0.35)
            text = params.get("instruction", "")
        else:
            raise ValueError(f"fake engine cannot do {task!r}")

        for step in range(1, steps + 1):
            ctx.progress(step, steps, f"denoise {step}/{steps}")
            time.sleep(delay)

        refs = [i for i in inputs if i.role == "reference"]
        self._label(image, task, text, seed, len(refs))
        out = ctx.output_path(f"{task}-{seed}.png")
        image.save(out)
        return [Output(out, {"seed": seed, "steps": steps})]

    @staticmethod
    def _pattern(width: int, height: int, seed: int) -> Image.Image:
        rng = random.Random(seed)
        a = tuple(rng.randrange(40, 200) for _ in range(3))
        b = tuple(rng.randrange(40, 200) for _ in range(3))
        gradient = Image.linear_gradient("L").resize((width, height))
        return Image.composite(Image.new("RGB", (width, height), a), Image.new("RGB", (width, height), b), gradient)

    @staticmethod
    def _label(image: Image.Image, task: str, text: str, seed: int, refs: int) -> None:
        draw = ImageDraw.Draw(image)
        size = max(14, image.width // 40)
        font = ImageFont.load_default(size=size)
        lines = [f"KINOKILN TEST PATTERN  ·  {task}  ·  seed {seed}"]
        if refs:
            lines.append(f"{refs} reference image(s)")
        lines += textwrap.wrap(text, width=max(20, image.width // (size // 2 + 1)))[:6]
        y = size
        for line in lines:
            draw.text((size, y), line, fill=(255, 255, 255), font=font, stroke_width=2, stroke_fill=(0, 0, 0))
            y += int(size * 1.4)
