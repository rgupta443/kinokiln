"""Cleaning up after a conversion: the originals go, everything still in use stays."""

import pytest

from kinokiln_worker.download import drop_original_weights


def add(hub, repo, files, layout):
    """A repo in the Hugging Face cache, in the old layout (each repo has its files) or the
    new one (repos link to files they share)."""
    folder = hub / f"models--{repo.replace('/', '--')}"
    snap = folder / "snapshots" / "abc"
    (folder / "blobs").mkdir(parents=True)
    (hub / "blobs").mkdir(exist_ok=True)
    for name, (digest, data) in files.items():
        blob = folder / "blobs" / digest
        if layout == "shared":
            (hub / "blobs" / digest).write_bytes(data)
            blob.symlink_to(f"../../blobs/{digest}")
        else:
            blob.write_bytes(data)
        path = snap / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.symlink_to("../" * len(path.relative_to(folder).parent.parts) + f"blobs/{digest}")
    return folder, snap


@pytest.mark.parametrize("layout", ["own", "shared"])
def test_originals_are_deleted_and_small_or_shared_files_stay(tmp_path, monkeypatch, layout):
    monkeypatch.setenv("HF_HOME", str(tmp_path))
    hub = tmp_path / "hub"
    hub.mkdir()
    both = ("cc", b"y" * 50)
    folder, snap = add(hub, "org/a", {
        "transformer/model.safetensors": ("aa", b"x" * 100),
        "tokenizer/tokenizer.json": ("bb", b"{}"),
        "text_encoder/model.safetensors": both,
    }, layout)
    _, other = add(hub, "org/b", {"text_encoder/model.safetensors": both}, layout)

    freed = drop_original_weights("org/a")

    assert freed == (100 if layout == "shared" else 150)
    assert (snap / "tokenizer/tokenizer.json").read_bytes() == b"{}"
    assert (other / "text_encoder/model.safetensors").read_bytes() == both[1]
    assert not [p for p in hub.rglob("*") if p.is_symlink() and not p.exists()], "dangling links"
    assert drop_original_weights("org/a") == 0
    assert drop_original_weights("org/missing") == 0
