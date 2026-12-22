"""The mflux image engines' model lifecycle against a stub model: resident (kept between
jobs) and low-memory (opened per job, parts dropped as the job stops needing them). No
weights or MLX needed."""

import sys
import threading
import tomllib
import types
from pathlib import Path
from types import SimpleNamespace

import pytest

from kinokiln_worker.base import Cancelled, Input, LoadContext, RunContext
from kinokiln_worker.engines.mflux_image import Flux2KleinEngine, SeedVR2Engine, ZImageTurboEngine

MANIFESTS = Path(__file__).resolve().parents[1] / "manifest"
PARAMS = {"prompt": "a lighthouse", "seed": 3, "width": 64, "height": 64}


class Channel:
    def send(self, msg_type, **fields):
        pass

    def log(self, message, level="info"):
        pass


class StubImage:
    def save(self, path):
        Path(path).write_bytes(b"png")


class StubModel:
    def __init__(self, loras, fail=None, cancel=None):
        self.loras, self.fail, self.cancel = loras, fail, cancel
        self.registered = []
        self.callbacks = SimpleNamespace(register=self.registered.append)
        self.generated = 0

    def generate_image(self, **kw):
        self.asked = kw
        if self.cancel is not None:
            self.cancel.set()
            # What mflux does each step: the reporter is the cancel point.
            self.registered[0].call_in_loop(0, kw["seed"], kw["prompt"], None,
                                            SimpleNamespace(num_inference_steps=9), None)
        if self.fail:
            raise self.fail
        self.generated += 1
        return SimpleNamespace(image=StubImage())


class StubSaver:
    def __init__(self, model, **kw):
        self.model, self.kw = model, kw


@pytest.fixture
def rig(tmp_path, monkeypatch):
    stub = types.ModuleType("mflux.callbacks.instances.memory_saver")
    stub.MemorySaver = StubSaver
    for name in ("mflux", "mflux.callbacks", "mflux.callbacks.instances"):
        monkeypatch.setitem(sys.modules, name, types.ModuleType(name))
    monkeypatch.setitem(sys.modules, stub.__name__, stub)
    built = []
    behaviour = {}

    def make(low_memory, cls=ZImageTurboEngine):
        eng = cls({"id": "z-image-turbo", "mflux": {"low_memory": low_memory}})
        monkeypatch.setattr(eng, "_is_saved", lambda: True)

        def construct(*, from_saved, loras=()):
            assert from_saved
            built.append(StubModel(loras, **behaviour))
            return built[-1]

        monkeypatch.setattr(eng, "_construct", construct)
        return eng

    capped = []
    monkeypatch.setattr("kinokiln_worker.engines.mflux_image.memory.configure", lambda: capped.append(len(built)))
    cancel = threading.Event()
    ctx = RunContext("j1", tmp_path, Channel(), cancel)
    return SimpleNamespace(make=make, built=built, behaviour=behaviour, ctx=ctx, cancel=cancel, capped=capped)


def test_resident_engine_loads_once_and_keeps_the_model(rig):
    eng = rig.make(low_memory=False)
    eng.load(LoadContext("z-image-turbo", {}, Channel()))
    assert len(rig.built) == 1
    for _ in range(2):
        assert eng.run("t2i", PARAMS, [], rig.ctx)[0].path.exists()
    assert len(rig.built) == 1 and rig.built[0].generated == 2
    assert eng.model is rig.built[0]
    assert rig.built[0].registered == [eng.reporter], "no memory saver on a resident model"


def test_low_memory_engine_opens_the_model_for_each_job_and_lets_it_go(rig):
    eng = rig.make(low_memory=True)
    eng.load(LoadContext("z-image-turbo", {}, Channel()))
    assert rig.built == [], "nothing is loaded until a job needs it"

    for n in (1, 2):
        assert eng.run("t2i", PARAMS, [], rig.ctx)[0].path.exists()
        assert len(rig.built) == n and rig.built[-1].generated == 1
        assert eng.model is None, "nothing is held between jobs"

    # MLX arrives with the model, inside the job: the cache cap is applied as it is opened.
    assert rig.capped == [1, 2]
    reporter, saver = rig.built[-1].registered
    assert reporter is eng.reporter
    # Drop the transformer before decoding; leave the cache limit and VAE tiling alone.
    assert saver.model is rig.built[-1]
    assert saver.kw == {"keep_transformer": False, "cache_limit_bytes": None}


def test_low_memory_engine_opens_each_job_with_its_own_loras(rig):
    eng = rig.make(low_memory=True)
    eng.run("t2i", {**PARAMS, "loras": [{"path": "/l/a.safetensors", "scale": 0.8}]}, [], rig.ctx)
    eng.run("t2i", PARAMS, [], rig.ctx)
    assert [m.loras for m in rig.built] == [(("/l/a.safetensors", 0.8),), ()]
    assert eng.loaded_loras == ()


def test_low_memory_engine_lets_go_after_a_failure_or_a_cancel(rig):
    eng = rig.make(low_memory=True)
    rig.behaviour["fail"] = RuntimeError("metal ran out of memory")
    with pytest.raises(RuntimeError, match="metal ran out"):
        eng.run("t2i", PARAMS, [], rig.ctx)
    assert eng.model is None and eng.reporter.ctx is None

    rig.behaviour.clear()
    rig.behaviour["cancel"] = rig.cancel
    with pytest.raises(Cancelled):
        eng.run("t2i", PARAMS, [], rig.ctx)
    assert eng.model is None and eng.reporter.ctx is None


@pytest.fixture
def klein(rig, monkeypatch):
    """A FLUX.2 klein engine whose two mflux pipelines are stubs that record their use."""
    opened = []

    def pipeline(kind):
        def open_(model_path, model_config, **loras):  # noqa: ARG001
            opened.append(kind)
            model = StubModel(())
            model.kind = kind
            return model

        return open_

    variants = types.ModuleType("mflux.models.flux2.variants")
    variants.Flux2Klein, variants.Flux2KleinEdit = pipeline("text"), pipeline("edit")
    for name in ("mflux.models", "mflux.models.flux2"):
        monkeypatch.setitem(sys.modules, name, types.ModuleType(name))
    monkeypatch.setitem(sys.modules, variants.__name__, variants)

    def make(low_memory):
        eng = Flux2KleinEngine({"id": "flux2-klein-4b", "mflux": {"low_memory": low_memory}})
        monkeypatch.setattr(eng, "_is_saved", lambda: True)
        monkeypatch.setattr(eng, "_model_config", lambda: None)
        return eng

    return SimpleNamespace(make=make, opened=opened, ctx=rig.ctx)


def test_flux_text_to_image_without_references_uses_the_text_pipeline(klein, tmp_path):
    """mflux's edit pipeline fails with no image, so plain text-to-image must not use it."""
    eng = klein.make(low_memory=True)
    asked = []
    real_attach = eng._attach
    eng._attach = lambda model: (asked.append(model), real_attach(model))

    assert eng.run("t2i", PARAMS, [], klein.ctx)[0].path.exists()
    ref = Input(tmp_path / "face.png", "reference")
    assert eng.run("t2i", PARAMS, [ref], klein.ctx)[0].path.exists()

    assert klein.opened == ["text", "edit"]
    text, edit = (m.asked for m in asked)
    assert "image_paths" not in text and "image_path" not in text
    assert edit["image_paths"] == [str(ref.path)]
    assert text["width"] == edit["width"] == 64


def test_flux_kept_in_memory_reopens_only_when_the_pipeline_changes(klein, tmp_path):
    eng = klein.make(low_memory=False)
    eng.load(LoadContext("flux2-klein-4b", {}, Channel()))
    ref = Input(tmp_path / "face.png", "reference")
    eng.run("t2i", PARAMS, [ref], klein.ctx)
    assert klein.opened == ["edit"], "the pipeline it loads with serves jobs that have images"
    eng.run("t2i", PARAMS, [], klein.ctx)
    eng.run("t2i", PARAMS, [], klein.ctx)
    assert klein.opened == ["edit", "text"]
    assert eng.model.kind == "text" and eng.model.generated == 2


def test_low_memory_is_off_unless_the_manifest_asks(rig):
    eng = SeedVR2Engine({"id": "seedvr2-3b"})
    assert eng.low_memory is False


@pytest.mark.parametrize(("name", "expected"),
                         [("z-image-turbo", True), ("flux2-klein-4b", True), ("seedvr2-3b", False)])
def test_shipped_manifests(name, expected):
    manifest = tomllib.loads((MANIFESTS / f"{name}.toml").read_text())
    assert bool(manifest["mflux"].get("low_memory", False)) is expected


def test_reference_side_shrinks_only_larger_references(tmp_path):
    from PIL import Image

    from kinokiln_worker.engines.mflux_image import _shrink

    big, small = tmp_path / "big.png", tmp_path / "small.png"
    Image.new("RGB", (896, 1120)).save(big)
    Image.new("RGB", (300, 200)).save(small)
    out = tmp_path / "out"
    out.mkdir()
    with Image.open(_shrink(str(big), 560, out)) as im:
        assert im.size == (448, 560)
    assert _shrink(str(small), 560, out) == str(small)
