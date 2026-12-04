"""Faces in video frames, for lip-sync: landmarks from Apple's Vision framework (on device,
nothing to download), the face crop MuseTalk expects, and a soft mask for pasting the new
mouth back.

Vision gives a 17-point jaw outline (temple, down round the chin, up to the other temple)
and the nose; that is all the crop and mask need.
"""

from __future__ import annotations

from dataclasses import dataclass

import numpy as np
from PIL import Image, ImageDraw, ImageFilter


@dataclass
class Face:
    jaw: np.ndarray  # (17, 2) pixel coordinates, top-left origin
    bridge_y: float  # a point on the nose bridge, two thirds of the way down to the tip
    nose_bottom_y: float

    def as_vector(self) -> np.ndarray:
        return np.concatenate([self.jaw.ravel(), [self.bridge_y, self.nose_bottom_y]])

    @staticmethod
    def from_vector(v: np.ndarray) -> "Face":
        return Face(v[:34].reshape(17, 2).copy(), float(v[34]), float(v[35]))

    @property
    def width(self) -> float:
        return float(self.jaw[:, 0].max() - self.jaw[:, 0].min())


def detect(frame: np.ndarray, near: Face | None = None, max_side: int = 720) -> Face | None:
    """The main face in an RGB frame: the one nearest ``near`` (the previous frame's face)
    if given, else the largest. None if there is no face with a full jaw outline."""
    import Quartz
    import Vision

    h, w = frame.shape[:2]
    scale = min(1.0, max_side / max(h, w))
    small = frame
    if scale < 1.0:
        small = np.asarray(Image.fromarray(frame).resize((round(w * scale), round(h * scale)), Image.BILINEAR))
    sh, sw = small.shape[:2]
    rgba = np.dstack([small, np.full((sh, sw, 1), 255, np.uint8)]).tobytes()
    provider = Quartz.CGDataProviderCreateWithData(None, rgba, len(rgba), None)
    image = Quartz.CGImageCreate(
        sw, sh, 8, 32, sw * 4, Quartz.CGColorSpaceCreateDeviceRGB(),
        Quartz.kCGImageAlphaNoneSkipLast, provider, None, False, Quartz.kCGRenderingIntentDefault,
    )
    handler = Vision.VNImageRequestHandler.alloc().initWithCGImage_options_(image, None)
    request = Vision.VNDetectFaceLandmarksRequest.alloc().init()
    ok, _err = handler.performRequests_error_([request], None)
    if not ok:
        return None

    faces = []
    for obs in request.results() or []:
        lm = obs.landmarks()
        if lm is None:
            continue
        bb = obs.boundingBox()

        def points(region):
            if region is None:
                return None
            pts = region.normalizedPoints()
            out = np.array([(pts[i].x, pts[i].y) for i in range(region.pointCount())], dtype=np.float64)
            # Normalised to the face box, origin bottom-left -> pixels, origin top-left.
            out[:, 0] = (bb.origin.x + out[:, 0] * bb.size.width) * w
            out[:, 1] = (1.0 - (bb.origin.y + out[:, 1] * bb.size.height)) * h
            return out

        jaw, crest, nose = points(lm.faceContour()), points(lm.noseCrest()), points(lm.nose())
        if jaw is None or crest is None or nose is None or len(jaw) != 17 or len(crest) < 4:
            continue
        bridge = crest[0, 1] + (crest[3, 1] - crest[0, 1]) * 2.0 / 3.0
        faces.append(Face(jaw, float(bridge), float(nose[:, 1].max())))
    if not faces:
        return None
    if near is not None:
        c = near.jaw.mean(axis=0)
        return min(faces, key=lambda f: float(np.linalg.norm(f.jaw.mean(axis=0) - c)))
    return max(faces, key=lambda f: f.width)


def smooth(faces: list[Face | None], radius: int = 2, max_gap: int = 6) -> list[Face | None]:
    """Steady the landmarks over time (a small Gaussian window), and fill short gaps where
    detection failed by interpolating between the faces either side."""
    n = len(faces)
    vecs = np.full((n, 36), np.nan)
    for i, f in enumerate(faces):
        if f is not None:
            vecs[i] = f.as_vector()
    have = ~np.isnan(vecs[:, 0])
    if not have.any():
        return [None] * n
    idx = np.arange(n)
    known = idx[have]
    filled = vecs.copy()
    for i in idx[~have]:
        before, after = known[known < i], known[known > i]
        if before.size and after.size and after[0] - before[-1] <= max_gap:
            a, b = before[-1], after[0]
            t = (i - a) / (b - a)
            filled[i] = vecs[a] * (1 - t) + vecs[b] * t
    ok = ~np.isnan(filled[:, 0])
    weights = np.exp(-0.5 * (np.arange(-radius, radius + 1) / max(radius / 1.5, 1e-6)) ** 2)
    out: list[Face | None] = []
    for i in range(n):
        if not ok[i]:
            out.append(None)
            continue
        lo, hi = max(0, i - radius), min(n, i + radius + 1)
        sel = ok[lo:hi]
        wts = weights[lo - i + radius : hi - i + radius][sel]
        out.append(Face.from_vector((filled[lo:hi][sel] * wts[:, None]).sum(0) / wts.sum()))
    return out


def crop_box(face: Face, width: int, height: int, margin: float = 0.05) -> tuple[int, int, int, int]:
    """MuseTalk's crop: jaw-wide, from as far above the nose bridge as the chin is below it,
    so the mouth fills the lower half; a little extra below the chin for an opening jaw."""
    x1, x2 = face.jaw[:, 0].min(), face.jaw[:, 0].max()
    chin = face.jaw[:, 1].max()
    half = max(chin - face.bridge_y, 8.0)
    y1 = face.bridge_y - half
    y2 = chin + margin * 2 * half
    box = (int(round(max(0, x1))), int(round(max(0, y1))),
           int(round(min(width, x2))), int(round(min(height, y2))))
    if box[2] - box[0] < 16 or box[3] - box[1] < 16:
        raise ValueError("face too small")
    return box


def mouth_mask(face: Face, box: tuple[int, int, int, int]) -> np.ndarray:
    """Soft mask (box-sized float32, 0-1) of the lower face: inside the jaw, from halfway
    down the nose to past the chin, feathered so the seam does not show. It starts above
    the upper lip so the feathering is over the nose (which MuseTalk redraws as it was),
    not the lips: a half-blended lip shows the old mouth through as a ghost."""
    x1, y1, x2, y2 = box
    bw, bh = x2 - x1, y2 - y1
    fw = max(face.width, 1.0)
    top = (face.bridge_y + face.nose_bottom_y) / 2
    jaw = face.jaw - np.array([x1, y1])
    cut = top - y1
    # The jaw outline below the cut, closed along it.
    pts = []
    for i, p in enumerate(jaw):
        if i > 0:
            q = jaw[i - 1]
            if (q[1] >= cut) != (p[1] >= cut):
                t = (cut - q[1]) / (p[1] - q[1])
                pts.append((q[0] + t * (p[0] - q[0]), cut))
        if p[1] >= cut:
            pts.append((p[0], p[1]))
    img = Image.new("L", (bw, bh), 0)
    if len(pts) >= 3:
        draw = ImageDraw.Draw(img)
        poly = [tuple(map(float, p)) for p in pts]
        draw.polygon(poly, fill=255)
        # Grow it outwards (mostly matters below the chin, where an open jaw reaches).
        draw.line(poly + [poly[0]], fill=255, width=max(2, int(0.10 * fw)), joint="curve")
        # ...but not upwards, towards the nose.
        draw.rectangle((0, 0, bw, max(0, int(cut))), fill=0)
    blur = max(1.0, 0.05 * fw)
    m = np.asarray(img.filter(ImageFilter.GaussianBlur(blur)), dtype=np.float32) / 255.0
    # Fade to nothing at the crop's edges: nothing outside the crop was generated.
    edge = max(2, int(0.04 * min(bw, bh)))
    ramp_x = np.clip(np.minimum(np.arange(bw), np.arange(bw)[::-1]) / edge, 0, 1)
    ramp_y = np.clip(np.minimum(np.arange(bh), np.arange(bh)[::-1]) / edge, 0, 1)
    return m * ramp_y[:, None] * ramp_x[None, :]


def paste(frame: np.ndarray, face_rgb: np.ndarray, box: tuple[int, int, int, int], mask: np.ndarray) -> np.ndarray:
    """Blend a generated 256x256 face crop back into ``frame`` (a copy is returned)."""
    x1, y1, x2, y2 = box
    gen = np.asarray(Image.fromarray(face_rgb).resize((x2 - x1, y2 - y1), Image.BICUBIC), dtype=np.float32)
    out = frame.copy()
    region = out[y1:y2, x1:x2].astype(np.float32)
    a = mask[..., None]
    out[y1:y2, x1:x2] = np.clip(region * (1 - a) + gen * a, 0, 255).round().astype(np.uint8)
    return out


def crop(frame: np.ndarray, box: tuple[int, int, int, int], size: int = 256) -> np.ndarray:
    x1, y1, x2, y2 = box
    return np.asarray(Image.fromarray(frame[y1:y2, x1:x2]).resize((size, size), Image.BICUBIC))
