"""Pure helpers in the model engines (no model weights needed)."""

from kinokiln_worker.engines.mflux_image import MAX_UPSCALE_PIXELS, _cap_scale, _fit_dims


def test_cap_scale_keeps_requests_that_fit():
    assert _cap_scale(2.0, 1024 * 1024, MAX_UPSCALE_PIXELS) == 2.0
    assert _cap_scale(1.5, 1344 * 768, MAX_UPSCALE_PIXELS) == 1.5


def test_cap_scale_reduces_in_quarter_steps():
    # 896x1120 at 4x would be 16 MP; the largest quarter step under 4.2 MP is 2.0.
    assert _cap_scale(4.0, 896 * 1120, MAX_UPSCALE_PIXELS) == 2.0
    # 1344x768 allows up to ~2.02x.
    assert _cap_scale(3.0, 1344 * 768, MAX_UPSCALE_PIXELS) == 2.0
    # Already at the cap: nothing left to upscale.
    assert _cap_scale(2.0, 2048 * 2048, MAX_UPSCALE_PIXELS) == 1.0


def test_fit_dims_keeps_aspect_and_multiple():
    assert _fit_dims(1024, 1024, 1536) == (1024, 1024)
    w, h = _fit_dims(4000, 3000, 1536)
    assert (w, h) == (1536, 1152)
    assert w % 16 == 0 and h % 16 == 0
