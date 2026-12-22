"""The way up a page stands."""
from __future__ import annotations

from pathlib import Path


AXIS_RATIO = 1.15          # how much spikier one projection profile must be to settle the page's axis
BAND_MARGIN = 0.03         # how much more of the page's ink the top band must hold to settle which way up it is
CENTROID_MARGIN = 0.045    # how far a text line's ink must sit off its middle to settle which way up it is
CLEAR_MARGIN = 1.25        # how much better the other way up must read before the page is turned for it
CLEAR_ROOM = 30            # and by how many points of a page's score, so a thin edge keeps the page as it came
RAMBLE_TOKENS_PER_CHAR = 3.0  # past this many tokens a character an answer is the model writing without the page
REPETITION_SHARE = 0.6     # past this share of repeated four-grams an answer is a loop, not a page
NOT_A_PAGE = -1            # what a loop is worth against a page read the right way up
MIN_LINES = 3              # fewer lines than this answer nothing about the way up


# ------------------------------------------------------------- the way up a page stands

def ink_array(path: Path, max_side: int = 900):
    """The page's dark pixels as a grid, Otsu-cut and shrunk to what the shapes need."""
    import numpy as np
    from PIL import Image
    with Image.open(path) as picture:
        picture = picture.convert("L")
        if max(picture.size) > max_side:
            scale = max_side / max(picture.size)
            picture = picture.resize((max(1, round(picture.width * scale)),
                                      max(1, round(picture.height * scale))), Image.LANCZOS)
        grid = np.asarray(picture, dtype=np.float32)
    hist, _ = np.histogram(grid, bins=256, range=(0, 256))
    hist = hist.astype(np.float64)
    total = hist.sum()
    index = np.arange(256, dtype=np.float64)
    weight_back, sum_back = total, float((hist * index).sum())
    weight_front = 0.0
    sum_front = 0.0
    best, cut = -1.0, 128
    for step in range(256):
        weight_front += hist[step]
        if weight_front == 0:
            continue
        weight_back = total - weight_front
        if weight_back == 0:
            break
        sum_front += hist[step] * step
        between = weight_front * weight_back * (sum_front / weight_front - (sum_back - sum_front) / weight_back) ** 2
        if between > best:
            best, cut = between, step
    return (grid < cut).astype(np.float32)


def binned(profile, bins: int = 128):
    """A projection profile gathered into a fixed number of bins, so two axes can be compared."""
    import numpy as np
    size = profile.size
    if size == 0:
        return profile
    padded = np.pad(profile, (0, (-size) % bins))
    return padded.reshape(bins, -1).sum(axis=1)


def spikiness(profile) -> float:
    """How far a projection profile stands from flat: a row of text makes peaks, an empty axis does not."""
    import numpy as np
    total = float(profile.sum())
    if total <= 0:
        return 0.0
    share = profile / total
    return float(share.size * ((share - 1.0 / share.size) ** 2).sum())


def line_centroid(ink) -> tuple[float | None, int]:
    """Where a text line's ink sits within its own height, averaged: upright words lean to the top."""
    import numpy as np
    rows = ink.sum(axis=1)
    if rows.size == 0 or float(rows.max()) <= 0:
        return None, 0
    limit = float(rows.mean()) * 1.5
    longest = max(4, int(rows.size * 0.06))
    centroids: list[float] = []
    start = None
    for index in range(rows.size + 1):
        on = index < rows.size and float(rows[index]) > limit
        if on and start is None:
            start = index
        elif not on and start is not None:
            length = index - start
            if 3 <= length <= longest:
                band = ink[start:index]
                weight = float(band.sum())
                if weight > 0:
                    profile = band.sum(axis=1)
                    centroids.append(float((profile * np.arange(length)).sum()) / weight / (length - 1))
            start = None
    if not centroids:
        return None, 0
    return float(np.mean(centroids)), len(centroids)


def band_balance(ink) -> tuple[float, float]:
    """How much of the page's ink lies in its top band and in its bottom band.

    A work plan carries its title in a dark bar across the top of the page and a light footer along the
    bottom, so the two bands are far from equal on the way up: on the pages this was measured over, a
    page standing right answers 0.59 of its ink in the top band against 0.01 in the bottom, and turned
    the other way those two figures change places.
    """
    height = ink.shape[0]
    edge = max(2, round(height * 0.08))
    total = float(ink.sum()) or 1.0
    return float(ink[:edge].sum()) / total, float(ink[-edge:].sum()) / total


def detect_rotation(png: Path) -> dict:
    """Which way a page must be turned, from its own ink, and which turns are worth reading.

    The two projection profiles settle the axis on their own: text makes peaks across its lines and a flat
    profile along them. Which way up the page stands within that axis the ink settles only sometimes. A page
    whose lines run across it and whose ink says nothing further is left as it was drawn -- a page turned
    away on a guess is worse than a page left as it came, and the reading step tries the other way up when
    the page answers nothing. A page whose lines run up it must be turned, and both turns are read.
    """
    import numpy as np
    ink = ink_array(png)
    rows = spikiness(binned(ink.sum(axis=1)))
    cols = spikiness(binned(ink.sum(axis=0)))
    ratio = round(rows / cols, 3) if cols > 0 else (999.0 if rows > 0 else 1.0)
    if ratio >= AXIS_RATIO:
        axis, candidates, sideways = "across", [0, 180], False
    elif ratio <= 1.0 / AXIS_RATIO:
        axis, candidates, sideways = "up", [90, 270], True
    else:
        return {"angle": 0, "how": "flat-axis", "axis": "unknown", "ratio": ratio,
                "centroid": None, "lines": 0, "candidates": [0]}

    scored = []
    for angle in candidates:
        # np.rot90 turns counter-clockwise, so a page upright after a clockwise turn of `angle` is k turns back.
        turned = np.rot90(ink, k=(-angle // 90) % 4)
        top, bottom = band_balance(turned)
        centroid, lines = line_centroid(turned)
        scored.append({"angle": angle, "band": round(top - bottom, 3), "top": round(top, 3),
                       "bottom": round(bottom, 3), "centroid": centroid, "lines": lines})

    # The dark title bar settles the way up where it stands out; where it does not, the lean of a text
    # line's own ink may. Neither is trusted on a thin edge: the reading step decides those.
    by_band = max(scored, key=lambda item: item["band"])
    band_clear = by_band["band"] >= BAND_MARGIN and all(
        item["angle"] == by_band["angle"] or item["band"] <= by_band["band"] - BAND_MARGIN for item in scored)
    by_centroid = min(scored, key=lambda item: item["centroid"] if item["centroid"] is not None else 1.0)
    centroid_clear = (by_centroid["centroid"] is not None and by_centroid["lines"] >= MIN_LINES
                      and by_centroid["centroid"] <= 0.5 - CENTROID_MARGIN)

    chosen = by_band if band_clear else (by_centroid if centroid_clear else None)
    report = {"ratio": ratio, "axis": axis,
              "band": by_band["band"], "top": by_band["top"], "bottom": by_band["bottom"],
              "centroid": None if by_centroid["centroid"] is None else round(by_centroid["centroid"], 3),
              "lines": by_centroid["lines"]}
    if chosen is not None:
        return {"angle": chosen["angle"], "how": "ink-band" if band_clear else "ink-lean",
                "candidates": [chosen["angle"]], **report}
    if not sideways:
        # The lines run across the page and the ink says nothing further: read it as it was drawn.
        return {"angle": 0, "how": "ink-kept", "candidates": [0], **report}
    # The lines run up the page, so it must be turned; which of the two turns is settled by reading both.
    return {"angle": None, "how": "sideways", "candidates": candidates, **report}


def turn_page(png: Path, angle: int, work: Path) -> Path:
    """The page turned clockwise to stand upright, kept beside the page it came from."""
    if angle % 360 == 0:
        return png
    from PIL import Image
    out = work / f"{png.stem}-up-{angle}.png"
    with Image.open(png) as picture:
        picture.transpose({90: Image.ROTATE_270, 180: Image.ROTATE_180,
                           270: Image.ROTATE_90}[angle % 360]).save(out, "PNG")
    return out
