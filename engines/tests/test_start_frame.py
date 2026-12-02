"""start_frame: images pass through; a video gives its last frame, to continue the shot."""

from PIL import Image

from kinokiln_worker.video import VideoWriter, start_frame


def test_image_passes_through(tmp_path):
    img = tmp_path / "a.png"
    Image.new("RGB", (8, 8)).save(img)
    assert start_frame(img, tmp_path) == img


def test_video_gives_its_last_frame(tmp_path):
    clip = tmp_path / "clip.mp4"
    with VideoWriter(clip, 64, 48, 24.0) as w:
        for i in range(30):
            # Dark frames, then a bright final one.
            w.write(Image.new("RGB", (64, 48), (250, 250, 250) if i == 29 else (10, 10, 10)))
    still = start_frame(clip, tmp_path)
    assert still.suffix == ".png" and still.exists()
    im = Image.open(still).convert("L")
    assert im.size == (64, 48)
    assert sum(im.getdata()) / (64 * 48) > 200, "the last frame, not an earlier one"
