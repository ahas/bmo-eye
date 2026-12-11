#!/usr/bin/env python3
"""Read a folder of documents page by page: their text layers as they stand, their pictures through an engine.

The `scan` command walks a folder and asks each document what it is -- page count, whether each page
carries a text layer, its declared rotation, its geometry and the pictures inside it -- so the run
knows which pages it can take as text and which it must read as pictures.

The `read` command works through that manifest: a page with a text layer of its own is taken from the
file as it stands, and a page that is a picture is drawn at a set resolution, turned upright and
transcribed by a local engine node, with its handwriting, signatures, stamps, drawings and unreadable
places marked in what it answers.

Before the first page is asked, the run checks each node it was given: what it serves and whether it
reads a picture at all, since a node's own health and model answers have been known to say it cannot.
Pages are read under the name the node serves, and a node that fails the check is set aside with its
reason. A byte-identical copy of a document is read once, and its answer is shared with every copy.

The scan records counts and shapes only, so it leaves nothing of what the documents say in the files it
makes. The read writes what a page says into its own page record under the run folder, and into no log:
a run's log holds page numbers, methods, timings and counts, never a word of a document.
"""
from __future__ import annotations

import argparse
import base64
import collections
import concurrent.futures
import dataclasses
import datetime
import fnmatch
import hashlib
import json
import os
import re
import subprocess
import sys
import tempfile
import threading
import time
import tomllib
import urllib.error
import urllib.request
from pathlib import Path

PDF = "pdf"
IMAGE = "image"
UNSUPPORTED = "unsupported"
IMAGE_SUFFIXES = {".png", ".jpg", ".jpeg", ".tif", ".tiff", ".bmp", ".webp", ".gif"}
# What this tool writes beside a document: its own output, never its input.
SIDECAR_SUFFIXES = {".md"}
# A page with fewer non-space characters than this carries no text layer worth reading as text.
MIN_PAGE_TEXT_CHARS = 20
# A raster covering this much of a page's area is a scanned page rather than a picture set in a form.
COVERING_AREA = 0.5
# A page under a full-page raster needs at least this many non-space characters for its text to be read
# as a layer: a scanner's watermark over such a raster sits far below it, real text far above.
MIN_SCANNED_TEXT_CHARS = 200

PAGE_SIZE = re.compile(r"^Page\s+(\d+)\s+size:\s+([\d.]+)\s+x\s+([\d.]+)\s+pts")
PAGE_ROT = re.compile(r"^Page\s+(\d+)\s+rot:\s+(-?\d+)")
WHITESPACE = re.compile(r"\s")

RUNS_ROOT = Path(os.path.expanduser("~/.local/share/bmo/data/eye/transcribe"))


def now() -> str:
    return datetime.datetime.now().astimezone().isoformat(timespec="seconds")


def run_tool(argv: list[str], timeout: int = 180) -> tuple[str | None, str | None]:
    try:
        done = subprocess.run(argv, capture_output=True, timeout=timeout)
    except (OSError, subprocess.TimeoutExpired) as exc:
        return None, f"{type(exc).__name__}: {exc}"
    if done.returncode != 0:
        text = done.stderr.decode("utf-8", "replace").strip() or f"exit {done.returncode}"
        return None, " | ".join(part.strip() for part in text.splitlines() if part.strip())[:300]
    return done.stdout.decode("utf-8", "replace"), None


def poppler_version() -> str | None:
    # pdfinfo -v answers on its standard error, so both streams are read here.
    try:
        done = subprocess.run(["pdfinfo", "-v"], capture_output=True, timeout=20)
    except (OSError, subprocess.TimeoutExpired):
        return None
    for line in (done.stdout + done.stderr).decode("utf-8", "replace").splitlines():
        if "version" in line.lower():
            return line.strip()
    return None


def sha256_of(path: Path) -> str:
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def pdf_fields(text: str) -> dict[str, str]:
    fields: dict[str, str] = {}
    for line in text.splitlines():
        if ":" in line:
            key, value = line.split(":", 1)
            fields.setdefault(key.strip(), value.strip())
    return fields


def parse_page_geometry(text: str, pages: int) -> list[dict]:
    """Per-page size and declared rotation, from `pdfinfo -f 1 -l N`."""
    geometry = [{"w_pt": None, "h_pt": None, "rot": None} for _ in range(pages)]
    for line in text.splitlines():
        line = line.strip()
        hit = PAGE_SIZE.match(line)
        if hit:
            index = int(hit.group(1)) - 1
            if 0 <= index < pages:
                geometry[index]["w_pt"] = float(hit.group(2))
                geometry[index]["h_pt"] = float(hit.group(3))
            continue
        hit = PAGE_ROT.match(line)
        if hit:
            index = int(hit.group(1)) - 1
            if 0 <= index < pages:
                geometry[index]["rot"] = int(hit.group(2)) % 360
    return geometry


def parse_page_text(text: str, pages: int) -> list[int]:
    """Non-space characters per page; poppler separates pages with a form feed."""
    chunks = text.split("\f")
    if len(chunks) > pages:
        chunks = chunks[:pages]
    while len(chunks) < pages:
        chunks.append("")
    return [len(WHITESPACE.sub("", chunk)) for chunk in chunks]


def parse_page_images(text: str, pages: int) -> list[dict]:
    """The largest raster on each page as a share of the page's area, from `pdfimages -list`."""
    seen = [{"images": 0, "in_area": 0.0, "ppi": 0} for _ in range(pages)]
    for line in text.splitlines():
        field = line.split()
        if len(field) < 16 or not field[0].isdigit():
            continue
        index = int(field[0]) - 1
        if not 0 <= index < pages:
            continue
        if field[2] != "image":
            continue
        try:
            width = float(field[3])
            height = float(field[4])
            x_ppi = float(field[12])
            y_ppi = float(field[13])
        except ValueError:
            continue
        if x_ppi <= 0 or y_ppi <= 0 or width <= 0 or height <= 0:
            continue
        row = seen[index]
        row["images"] += 1
        row["ppi"] = max(row["ppi"], int(round(min(x_ppi, y_ppi))))
        # The page's area is only known once its size is, so keep the largest raster's extent in inches.
        row["in_area"] = max(row["in_area"], (width / x_ppi) * (height / y_ppi))
    return seen


def page_row(n: int, width, height, rot: int, chars: int, images: int, in_area: float, ppi: int) -> dict:
    """One page as the run sees it: its geometry, its text, and the raster that covers it."""
    area = 0.0
    if width and height:
        area = round(min(2.0, in_area / ((width / 72.0) * (height / 72.0))), 2)
    covers = area >= COVERING_AREA
    trusted = chars >= (MIN_SCANNED_TEXT_CHARS if covers else MIN_PAGE_TEXT_CHARS)
    if trusted:
        note = ""
    elif covers:
        note = "scan" if chars == 0 else "stamp"
    else:
        note = "blank" if chars == 0 else "sparse"
    return {
        "n": n,
        "w_pt": width,
        "h_pt": height,
        "rot": rot,
        "orientation": None if not width else ("landscape" if width > height else "portrait"),
        "text_chars": chars,
        "text_trusted": trusted,
        "text_note": note,
        "images": images,
        "image_area": area,
        "image_ppi": ppi,
    }


def inspect_pdf(path: Path) -> dict:
    head, err = run_tool(["pdfinfo", "-enc", "UTF-8", str(path)])
    if head is None:
        return {"status": "error", "error": f"pdfinfo: {err}", "pages": 0, "page": []}
    fields = pdf_fields(head)
    try:
        pages = int(fields.get("Pages", "0"))
    except ValueError:
        pages = 0
    if (fields.get("Encrypted", "no") or "no").lower() != "no":
        return {"status": "error", "error": "encrypted", "pages": pages, "page": [],
                "pdf_version": fields.get("PDF version"), "producer": fields.get("Producer"),
                "creator": fields.get("Creator")}
    if pages <= 0:
        return {"status": "ok", "error": None, "pages": 0, "page": [],
                "pdf_version": fields.get("PDF version"), "producer": fields.get("Producer"),
                "creator": fields.get("Creator")}

    detail, err = run_tool(["pdfinfo", "-enc", "UTF-8", "-f", "1", "-l", str(pages), str(path)])
    geometry = parse_page_geometry(detail or "", pages)
    if err:
        return {"status": "error", "error": f"pdfinfo pages: {err}", "pages": pages, "page": []}

    body, err = run_tool(["pdftotext", "-enc", "UTF-8", "-layout", "-f", "1", "-l", str(pages),
                          str(path), "-"])
    chars = parse_page_text(body or "", pages)
    text_error = err

    listing, err = run_tool(["pdfimages", "-list", "-f", "1", "-l", str(pages), str(path)])
    images = parse_page_images(listing or "", pages)
    image_error = err

    page = [page_row(index + 1, geometry[index]["w_pt"], geometry[index]["h_pt"],
                     geometry[index]["rot"] if geometry[index]["rot"] is not None else 0,
                     chars[index], images[index]["images"], images[index]["in_area"], images[index]["ppi"])
            for index in range(pages)]

    error = text_error or image_error
    return {
        "status": "ok" if error is None else "partial",
        "error": error,
        "pages": pages,
        "page": page,
        "pdf_version": fields.get("PDF version"),
        "producer": fields.get("Producer"),
        "creator": fields.get("Creator"),
        "optimized": (fields.get("Optimized") or "").lower() == "yes",
    }


def inspect_image_file(path: Path) -> dict:
    try:
        from PIL import Image
    except ImportError:
        return {"status": "error", "error": "no image reader", "pages": 1, "page": []}
    try:
        with Image.open(path) as picture:
            width, height = picture.size
            dpi = picture.info.get("dpi") or (0, 0)
            made_by = picture.format
    except Exception as exc:
        return {"status": "error", "error": f"image: {type(exc).__name__}: {exc}", "pages": 1, "page": []}
    x_dpi = int(dpi[0]) if dpi and dpi[0] else 150
    y_dpi = int(dpi[1]) if len(dpi) > 1 and dpi[1] else x_dpi
    in_w, in_h = width / x_dpi, height / y_dpi
    return {
        "status": "ok",
        "error": None,
        "pages": 1,
        "page": [page_row(1, round(in_w * 72, 2), round(in_h * 72, 2), 0, 0, 1, in_w * in_h,
                          min(x_dpi, y_dpi))],
        "pdf_version": None,
        "producer": made_by,
        "creator": None,
        "optimized": False,
    }


def route_of(kind: str, pages: int, page: list[dict]) -> tuple[str, str, int]:
    """The route the document takes, its text layer, and how many pages the engine must read."""
    if kind == UNSUPPORTED:
        return "unsupported", "none", 0
    if pages <= 0:
        return "empty", "none", 0
    with_text = [row for row in page if row["text_trusted"]]
    scanned = [row for row in page if row["text_note"] in ("scan", "stamp")]
    if len(with_text) == pages:
        return "text", "full", 0
    if not with_text:
        return ("image", "none", pages) if scanned else ("blank", "none", pages)
    return "mixed", "partial", pages - len(with_text)


def folder_parts(rel: Path) -> dict:
    """Where a document stands under the root, by position: the site, the period and the folder it sits in."""
    parts = list(rel.parts[:-1])
    return {"depth": len(parts),
            "site": parts[0] if parts else "",
            "period": parts[1] if len(parts) > 1 else "",
            "category": parts[-1] if parts else ""}


def split_rel(root: Path, path: Path) -> Path:
    try:
        return path.relative_to(root)
    except ValueError:
        return Path(*[part for part in re.split(r"[/\\]+", str(path)) if part and part != "."])


def kind_of(path: Path) -> str:
    suffix = path.suffix.lower()
    if suffix == ".pdf":
        return PDF
    if suffix in IMAGE_SUFFIXES:
        return IMAGE
    return UNSUPPORTED


def scan_one(path: Path, root: Path) -> dict:
    started = time.time()
    row: dict = {"scanned_at": now()}
    try:
        stat = path.stat()
    except OSError as exc:
        stat = None
        row["status"] = "error"
        row["error"] = f"stat: {type(exc).__name__}: {exc}"
    rel = split_rel(root, path)
    kind = kind_of(path)
    row.update({
        "source_path": str(path),
        "rel_path": rel.as_posix(),
        "name": path.name,
        "stem": path.stem,
        "format": kind,
        "suffix": path.suffix.lower(),
        "bytes": stat.st_size if stat else None,
        "mtime": (datetime.datetime.fromtimestamp(stat.st_mtime).astimezone().isoformat(timespec="seconds")
                  if stat else None),
    })
    row.update(folder_parts(rel))

    # One document that cannot be read must not stop a run through a whole folder.
    try:
        if kind == UNSUPPORTED:
            inspection = {"status": row.get("status", "ok"), "error": row.get("error"),
                          "pages": 0, "page": []}
        elif kind == PDF:
            inspection = inspect_pdf(path)
        else:
            inspection = inspect_image_file(path)
    except Exception as exc:
        inspection = {"status": "error", "error": f"{type(exc).__name__}: {exc}", "pages": 0, "page": []}

    route, layer, engine_pages = route_of(kind, inspection["pages"], inspection["page"])
    status = inspection["status"] if "status" not in row else row["status"]
    if status == "error":
        route, layer, engine_pages = "error", "none", 0
    row.update({
        "status": status,
        "error": inspection.get("error") or row.get("error"),
        "pages": inspection["pages"],
        "page": inspection["page"],
        "route": route,
        "text_layer": layer,
        "engine_pages": engine_pages,
        "text_pages": sum(1 for p in inspection["page"] if p["text_trusted"]),
        "scan_pages": sum(1 for p in inspection["page"] if p["text_note"] in ("scan", "stamp")),
        "stamp_pages": sum(1 for p in inspection["page"] if p["text_note"] == "stamp"),
        "blank_pages": sum(1 for p in inspection["page"] if p["text_note"] in ("blank", "sparse")),
        "landscape_pages": sum(1 for p in inspection["page"] if p["orientation"] == "landscape"),
        "declared_rot": sorted({p["rot"] for p in inspection["page"]}),
        "scan_ppi": max([p["image_ppi"] for p in inspection["page"]], default=0),
        "pdf_version": inspection.get("pdf_version"),
        "producer": inspection.get("producer"),
        "creator": inspection.get("creator"),
    })
    if kind != UNSUPPORTED and row.get("bytes"):
        try:
            row["sha256"] = sha256_of(path)
        except OSError as exc:
            row["sha256"] = None
            row["error"] = f"{row['error']} sha256: {type(exc).__name__}".strip()
    else:
        row["sha256"] = None
    row["doc_id"] = hashlib.sha1(str(path).encode("utf-8")).hexdigest()[:16]
    row["scan_ms"] = int((time.time() - started) * 1000)
    return row


def walk_documents(root: Path, include: str | None) -> list[Path]:
    found: list[Path] = []
    for dirpath, dirnames, filenames in os.walk(root):
        dirnames[:] = sorted(name for name in dirnames if not name.startswith("."))
        for name in sorted(filenames):
            if name.startswith("."):
                continue
            path = Path(dirpath) / name
            if not path.is_file():
                continue
            if path.suffix.lower() in SIDECAR_SUFFIXES:
                continue
            if include and not (fnmatch.fnmatch(path.name, include)
                                or fnmatch.fnmatch(split_rel(root, path).as_posix(), include)):
                continue
            found.append(path)
    return found


def load_manifest(path: Path) -> dict[str, dict]:
    rows: dict[str, dict] = {}
    if not path.exists():
        return rows
    for line in path.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if not line:
            continue
        try:
            row = json.loads(line)
        except json.JSONDecodeError:
            continue
        if isinstance(row, dict) and row.get("source_path"):
            rows[row["source_path"]] = row
    return rows


def reusable(old: dict, path: Path) -> bool:
    try:
        stat = path.stat()
    except OSError:
        return False
    stamp = datetime.datetime.fromtimestamp(stat.st_mtime).astimezone().isoformat(timespec="seconds")
    return (old.get("status") in ("ok", "partial") and old.get("bytes") == stat.st_size
            and old.get("mtime") == stamp)


def tally(rows: list[dict], key: str) -> dict:
    out: dict[str, int] = {}
    for row in rows:
        out[str(row.get(key))] = out.get(str(row.get(key)), 0) + 1
    return dict(sorted(out.items(), key=lambda item: (-item[1], item[0])))


def group_sum(rows: list[dict], key: str) -> dict:
    out: dict[str, dict] = {}
    for row in rows:
        slot = out.setdefault(str(row.get(key)), {"documents": 0, "pages": 0, "engine_pages": 0})
        slot["documents"] += 1
        slot["pages"] += row.get("pages") or 0
        slot["engine_pages"] += row.get("engine_pages") or 0
    return dict(sorted(out.items(), key=lambda item: -item[1]["documents"]))


def duplicate_groups(rows: list[dict]) -> dict:
    by_hash: dict[str, list[dict]] = {}
    for row in rows:
        if row.get("sha256"):
            by_hash.setdefault(row["sha256"], []).append(row)
    groups = [copies for copies in by_hash.values() if len(copies) > 1]
    saved = sum((len(copies) - 1) * max(row.get("pages") or 0 for row in copies) for copies in groups)
    return {"groups": len(groups), "documents_in_groups": sum(len(copies) for copies in groups),
            "pages_saved_if_deduplicated": saved,
            "largest": sorted(({"sha256": copies[0]["sha256"][:16], "copies": len(copies),
                                "pages": copies[0].get("pages"),
                                "paths": [row["rel_path"] for row in copies][:3]}
                               for copies in groups), key=lambda g: -g["copies"])[:10]}


def write_json(path: Path, value) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(path.suffix + ".tmp")
    tmp.write_text(json.dumps(value, ensure_ascii=False, indent=1), encoding="utf-8")
    os.replace(tmp, path)


def cmd_scan(args: argparse.Namespace) -> int:
    root = Path(os.path.expanduser(args.root)).resolve()
    if not root.is_dir():
        print(f"no such folder: {root}", file=sys.stderr)
        return 2
    out = Path(os.path.expanduser(args.out)) if args.out else RUNS_ROOT / args.run
    out.mkdir(parents=True, exist_ok=True)
    manifest = out / "manifest.jsonl"
    log = out / "scan.log"

    paths = walk_documents(root, args.include)
    if args.only:
        needle = args.only.lower()
        paths = [p for p in paths if needle in str(p).lower()]
    if args.limit:
        paths = paths[:args.limit]

    done = {} if args.force else load_manifest(manifest)
    keep = {p: done[str(p)] for p in paths if str(p) in done and reusable(done[str(p)], p)}
    todo = [p for p in paths if p not in keep]
    print(f"root {root}\ndocuments {len(paths)}  reuse {len(keep)}  to scan {len(todo)}  jobs {args.jobs}")
    if args.dry_run:
        for path in paths[:20]:
            print(" ", split_rel(root, path).as_posix())
        return 0

    started = time.time()
    lock = threading.Lock()
    rows: list[dict] = list(keep.values())
    log_handle = open(log, "a", encoding="utf-8")
    manifest_handle = open(manifest, "a", encoding="utf-8")

    def work(path: Path) -> dict:
        try:
            return scan_one(path, root)
        except Exception as exc:
            return {"source_path": str(path), "rel_path": split_rel(root, path).as_posix(),
                    "status": "error", "error": f"{type(exc).__name__}: {exc}",
                    "pages": 0, "page": [], "route": "error", "text_layer": "none",
                    "engine_pages": 0, "format": kind_of(path), "doc_id": None}

    try:
        with concurrent.futures.ThreadPoolExecutor(max_workers=max(1, args.jobs)) as pool:
            for index, row in enumerate(pool.map(work, todo), 1):
                with lock:
                    rows.append(row)
                    manifest_handle.write(json.dumps(row, ensure_ascii=False) + "\n")
                    manifest_handle.flush()
                    log_handle.write(f"{now()}\t{row.get('rel_path')}\t{row.get('route')}\t"
                                     f"{row.get('pages')}\t{row.get('engine_pages')}\t{row.get('scan_ms')}ms\t"
                                     f"{row.get('error') or ''}\n")
                    log_handle.flush()
                if index % 25 == 0 or index == len(todo):
                    print(f"  {index}/{len(todo)}  {int(time.time() - started)}s")
    finally:
        manifest_handle.close()
        log_handle.close()

    # Rewrite the manifest whole so a re-scan of one document replaces its earlier row.
    ordered = sorted(rows, key=lambda r: r.get("rel_path") or "")
    tmp = manifest.with_suffix(".jsonl.tmp")
    with open(tmp, "w", encoding="utf-8") as handle:
        for row in ordered:
            handle.write(json.dumps(row, ensure_ascii=False) + "\n")
    os.replace(tmp, manifest)

    summary = {
        "at": now(),
        "root": str(root),
        "node": os.uname().nodename,
        "poppler": poppler_version(),
        "seconds": round(time.time() - started, 1),
        "documents": len(ordered),
        "pages": sum(r.get("pages") or 0 for r in ordered),
        "engine_pages": sum(r.get("engine_pages") or 0 for r in ordered),
        "stamp_pages": sum(r.get("stamp_pages") or 0 for r in ordered),
        "bytes": sum(r.get("bytes") or 0 for r in ordered),
        "by_route": tally(ordered, "route"),
        "by_format": tally(ordered, "format"),
        "by_status": tally(ordered, "status"),
        "by_text_layer": tally(ordered, "text_layer"),
        "by_site": group_sum(ordered, "site"),
        "by_category": group_sum(ordered, "category"),
        "by_period": group_sum(ordered, "period"),
        "declared_rot": tally(ordered, "declared_rot"),
        "scan_ppi": tally(ordered, "scan_ppi"),
        "producer": tally(ordered, "producer"),
        "duplicates": duplicate_groups(ordered),
        "unreadable_total": sum(1 for r in ordered
                                if r.get("status") == "error" or r.get("route") == "unsupported"),
        "unreadable": [{"path": r.get("rel_path"), "error": r.get("error")}
                       for r in ordered if r.get("status") == "error" or r.get("route") == "unsupported"][:200],
        "largest": [{"path": r.get("rel_path"), "bytes": r.get("bytes"), "pages": r.get("pages")}
                    for r in sorted(ordered, key=lambda r: -(r.get("bytes") or 0))[:10]],
    }
    write_json(out / "summary.json", summary)

    print(f"\n{summary['documents']} documents, {summary['pages']} pages, "
          f"{summary['engine_pages']} pages need the engine, {summary['bytes'] / 1e6:.0f} MB, "
          f"{summary['seconds']}s")
    for name in ("by_route", "by_format", "by_status", "by_text_layer"):
        print(f"  {name}: " + ", ".join(f"{k}={v}" for k, v in summary[name].items()))
    dup = summary["duplicates"]
    print(f"  duplicates: {dup['groups']} groups over {dup['documents_in_groups']} documents, "
          f"{dup['pages_saved_if_deduplicated']} pages saved if read once each")
    print(f"wrote {manifest}\nwrote {out / 'summary.json'}")
    return 0


# ------------------------------------------------------------------ page reading

# The settings that name the engine nodes, the same file the service reads (docs/engines.md).
DEFAULT_SETTINGS = "~/.local/share/bmo/data/eye/settings.toml"
OPENROUTER_ADDRESS = "https://openrouter.ai/api/v1"

DEFAULT_DPI = 300          # the band the plan measured: 200~300 dpi over a page
DEFAULT_MAX_SIDE = 2400    # a node's picture reader keeps ~300 tokens of a picture, so nothing above this is seen
DEFAULT_MAX_TOKENS = 4096  # the room a page's transcription is given, as the unit's own `read` gives it
DEFAULT_PROBE_TOKENS = 256  # the room a turn of a page is tried out in: a wrong way up rambles to its cap
DEFAULT_TIMEOUT = 300      # a page is waited for however long its node reads

# The words a node must read back from a probe picture before the run shows it a page. A node's `/health`
# answered `images: false` and its `/v1/models` answered text-only modalities while it read pictures fine,
# so nothing but a picture it reads settles whether a node reads.
PROBE_TEXT = "TESTER 4873 PAGE"
PROBE_PROMPT = ("Read the words printed on this picture exactly as they stand. "
                "Answer with those words and nothing else.")
PROBE_ANSWER_TOKENS = 64   # the room a probe answer is given: it has a handful of words to say

AXIS_RATIO = 1.15          # how much spikier one projection profile must be to settle the page's axis
BAND_MARGIN = 0.03         # how much more of the page's ink the top band must hold to settle which way up it is
CENTROID_MARGIN = 0.045    # how far a text line's ink must sit off its middle to settle which way up it is
CLEAR_MARGIN = 1.25        # how much better the other way up must read before the page is turned for it
CLEAR_ROOM = 30            # and by how many points of a page's score, so a thin edge keeps the page as it came
RAMBLE_TOKENS_PER_CHAR = 3.0  # past this many tokens a character an answer is the model writing without the page
REPETITION_SHARE = 0.6     # past this share of repeated four-grams an answer is a loop, not a page
NOT_A_PAGE = -1            # what a loop is worth against a page read the right way up
MIN_LINES = 3              # fewer lines than this answer nothing about the way up
SET_ASIDE_AFTER = 3        # calls a node may fail in a row before the run stops asking it

# What a page's answer carries in place of what is not printed text. These stand in Korean because the
# owner reads them in the Markdown file beside the document and this script stands outside any language
# pack; the engine itself is asked in English, and only these labels and their reasons are Korean.
MARKERS = {
    "handwriting": "[손글씨]",
    "signature": "[서명]",
    "stamp": "[도장]",
    "picture": "[그림]",
    "unreadable": "[읽지 못함",
    "uncertain": "⟨확인 필요",
}

TRANSCRIBE_PROMPT = """Transcribe this page of a Korean construction safety work plan exactly as it stands, as Markdown.
- Keep the page's tables as Markdown tables, row by row, and keep headings, field labels and checkboxes where they sit.
- Write what the page says in the language it is written in. Never translate, never reword, never complete a word the page leaves unclear.
- Mark what is not printed text, on its own line where it stands:
  [손글씨] for handwriting, then what the handwriting says
  [서명] for a signature
  [도장] for a stamp or seal
  [그림] for a picture, drawing or diagram, with one line saying what it shows
  [읽지 못함: reason] for anything you cannot read
- Where a letter is unclear, keep the letter the page shows and put ⟨확인 필요: reason⟩ after it. Do not guess a word into being.
- Print nothing that is not on the page: no preamble, no closing remark."""

PART_NOTES = {
    "top": "Only the top of the page is shown; transcribe what stands on it and stop.",
    "bottom": "Only the bottom of the page is shown; transcribe what stands on it.",
}

HANGUL = re.compile(r"[가-힯]")
LETTER = re.compile(r"[가-힯A-Za-z0-9]")
MIN_PAGE_LETTERS = 24  # a page answering fewer letters than this answered nothing, in either way up


class ReadError(Exception):
    """A page the run cannot answer, with the reason a person can read."""


@dataclasses.dataclass
class Backend:
    """One engine a page is shown to: a local node, or a hosted backend once it is allowed."""

    kind: str
    name: str
    url: str
    model: str
    key_file: str
    thinking_off: dict
    _key: str | None = dataclasses.field(default=None, repr=False, compare=False)

    def key(self) -> str:
        if self._key is None:
            path = Path(os.path.expanduser(self.key_file))
            self._key = path.read_text(encoding="utf-8").strip()
        return self._key


def load_backends(settings_path: str, allow_hosted: bool, named: list[str]) -> tuple[list[Backend], list[str]]:
    """The engines the settings name, in the order the run asks them, and what it skipped and why."""
    notes: list[str] = []
    path = Path(os.path.expanduser(settings_path))
    if not path.is_file():
        return [], [f"no settings at {path}"]
    try:
        raw = tomllib.loads(path.read_text(encoding="utf-8"))
    except (tomllib.TOMLDecodeError, OSError) as exc:
        return [], [f"settings {path}: {type(exc).__name__}: {exc}"]

    backends: list[Backend] = []
    for node in (raw.get("local") or {}).get("nodes") or []:
        name = str(node.get("name") or node.get("address") or "")
        if not node.get("address") or not node.get("model"):
            notes.append(f"node {name or '?'} names no address or model")
            continue
        if named and name not in named:
            continue
        backends.append(Backend("local", name, f"http://{node['address']}/v1/chat/completions",
                                str(node["model"]), str(node.get("key_file") or ""),
                                {"chat_template_kwargs": {"enable_thinking": False}}))
    if allow_hosted:
        hosted = (raw.get("hosted") or {}).get("openrouter") or {}
        if hosted.get("enabled"):
            address = str(hosted.get("address") or OPENROUTER_ADDRESS).rstrip("/")
            backends.append(Backend("hosted", "openrouter", f"{address}/chat/completions",
                                    str(hosted.get("model") or ""), str(hosted.get("key_file") or ""),
                                    {"reasoning": {"enabled": False}}))
        else:
            notes.append("the hosted backend is asked but the settings do not enable it")
    if named:
        missing = [name for name in named if name not in {b.name for b in backends}]
        if missing:
            notes.append("no settings node named: " + ", ".join(missing))
    return backends, notes


class BackendPool:
    """The engines a run may ask, one page at a time on each; a node that keeps failing is set aside."""

    def __init__(self, backends: list[Backend]):
        self._backends = backends
        self._idle = collections.deque(backends)
        self._cond = threading.Condition()
        self._failures = {backend.name: 0 for backend in backends}
        self._setaside: dict[str, str] = {}
        self._calls: collections.Counter = collections.Counter()
        self._seconds: collections.Counter = collections.Counter()
        self._tokens_out: collections.Counter = collections.Counter()

    def size(self) -> int:
        return len(self._backends)

    def acquire(self, wait: int = 900) -> Backend | None:
        """An engine no other thread holds, or None once none is left to ask or none came free in `wait`."""
        deadline = time.time() + wait
        with self._cond:
            while True:
                while self._idle:
                    backend = self._idle.popleft()
                    if backend.name not in self._setaside:
                        return backend
                if all(backend.name in self._setaside for backend in self._backends):
                    return None
                left = deadline - time.time()
                if left <= 0:
                    return None
                self._cond.wait(min(5.0, left))

    def release(self, backend: Backend, ok: bool, seconds: float = 0.0,
                output_tokens: int = 0, reason: str | None = None) -> None:
        with self._cond:
            self._calls[backend.name] += 1
            self._seconds[backend.name] += seconds
            self._tokens_out[backend.name] += output_tokens
            if ok:
                self._failures[backend.name] = 0
            else:
                self._failures[backend.name] += 1
                if self._failures[backend.name] >= SET_ASIDE_AFTER:
                    self._setaside[backend.name] = (reason or "failed")[:200]
            self._idle.append(backend)
            self._cond.notify_all()

    def report(self) -> dict:
        with self._cond:
            return {"calls": dict(self._calls), "seconds": {k: round(v, 1) for k, v in self._seconds.items()},
                    "output_tokens": dict(self._tokens_out), "failures": dict(self._failures),
                    "set_aside": dict(self._setaside)}


def ask_backend(backend: Backend, pictures: list[Path], prompt: str, max_tokens: int,
                timeout: int) -> dict:
    """One picture read by one engine, as the unit's own `read` sends it (docs/engines.md)."""
    content: list[dict] = [{"type": "text", "text": prompt}]
    for path in pictures:
        kind = "png" if path.suffix.lower() == ".png" else "jpeg"
        data = base64.b64encode(path.read_bytes()).decode("ascii")
        content.append({"type": "image_url", "image_url": {"url": f"data:image/{kind};base64,{data}"}})
    body = {"model": backend.model, "messages": [{"role": "user", "content": content}],
            "max_tokens": max_tokens, "temperature": 0, "stream": False}
    body.update(backend.thinking_off)
    request = urllib.request.Request(
        backend.url, data=json.dumps(body).encode("utf-8"),
        headers={"content-type": "application/json", "authorization": f"Bearer {backend.key()}"})
    started = time.time()
    try:
        with urllib.request.urlopen(request, timeout=timeout) as response:
            payload = json.load(response)
    except urllib.error.HTTPError as exc:
        detail = exc.read().decode("utf-8", "replace")[:200] if exc.fp else str(exc)
        raise ReadError(f"{backend.name} HTTP {exc.code}: {detail}") from exc
    except (urllib.error.URLError, TimeoutError, OSError) as exc:
        raise ReadError(f"{backend.name}: {type(exc).__name__}: {exc}") from exc
    except json.JSONDecodeError as exc:
        raise ReadError(f"{backend.name}: the answer did not read: {exc}") from exc

    choice = (payload.get("choices") or [{}])[0]
    message = choice.get("message") or {}
    text = message.get("content") or ""
    finish = choice.get("finish_reason")
    timings = payload.get("timings") or {}
    usage = payload.get("usage") or {}
    prompt_tokens = timings.get("prompt_n", usage.get("prompt_tokens"))
    output_tokens = timings.get("predicted_n", usage.get("completion_tokens"))
    if not text.strip():
        reason = message.get("reasoning_content")
        raise ReadError(f"{backend.name} answered no words"
                        + (f" (it thought {len(reason)} characters)" if reason else f" ({finish})"))
    return {"text": text, "finish": finish, "seconds": round(time.time() - started, 1),
            "prompt_tokens": prompt_tokens, "output_tokens": output_tokens}


def ask_engine(pool: BackendPool, pictures: list[Path], prompt: str, max_tokens: int,
               timeout: int) -> dict:
    """One picture read by the first engine that answers it, trying the others as each fails."""
    last: str | None = None
    for _ in range(max(1, pool.size())):
        backend = pool.acquire(timeout * 3)
        if backend is None:
            break
        started = time.time()
        answer: dict | None = None
        reason: str | None = None
        try:
            answer = ask_backend(backend, pictures, prompt, max_tokens, timeout)
        except ReadError as exc:
            reason = str(exc)
        except Exception as exc:  # a node that answers oddly must not hold its seat from the run
            reason = f"{type(exc).__name__}: {exc}"
        finally:
            # The seat is given back whatever the call did with it, or the run waits on a node nobody holds.
            pool.release(backend, ok=answer is not None, seconds=time.time() - started,
                         output_tokens=(answer or {}).get("output_tokens") or 0, reason=reason)
        if answer is None:
            last = reason
            continue
        answer["backend"] = backend.name
        answer["kind"] = backend.kind
        answer["model"] = backend.model
        return answer
    raise ReadError(last or "no engine answered: every node the settings name is set aside or came free")


# ---------------------------------------------------------------- the run-start engine check

def node_get(backend: Backend, suffix: str, timeout: int) -> dict:
    """One GET to a node's own address, beside the chat URL the settings give it."""
    root = backend.url.split("/v1/")[0]
    request = urllib.request.Request(root + suffix,
                                     headers={"authorization": f"Bearer {backend.key()}"})
    try:
        with urllib.request.urlopen(request, timeout=timeout) as response:
            return json.load(response)
    except urllib.error.HTTPError as exc:
        detail = exc.read().decode("utf-8", "replace")[:200] if exc.fp else str(exc)
        raise ReadError(f"{backend.name} HTTP {exc.code}: {detail}") from exc
    except (urllib.error.URLError, TimeoutError, OSError) as exc:
        raise ReadError(f"{backend.name}: {type(exc).__name__}: {exc}") from exc
    except json.JSONDecodeError as exc:
        raise ReadError(f"{backend.name}: the answer did not read: {exc}") from exc


def make_probe_picture(work: Path) -> Path:
    """A white card with the probe's words printed on it, enlarged so a picture reader sees them."""
    from PIL import Image, ImageDraw
    line = Image.new("L", (8, 8), "white")
    left, top, right, bottom = ImageDraw.Draw(line).textbbox((0, 0), PROBE_TEXT)
    width, height = right - left + 16, bottom - top + 16
    picture = Image.new("L", (width, height), "white")
    ImageDraw.Draw(picture).text((8 - left, 8 - top), PROBE_TEXT, fill=0)
    picture = picture.resize((width * 8, height * 8), Image.NEAREST)
    path = work / "probe.png"
    picture.save(path)
    return path


def check_backend(backend: Backend, probe_png: Path, timeout: int) -> dict:
    """What one node serves and whether it reads a picture: its own name first, then the probe's words."""
    info = {"served": [], "model": backend.model, "engine": None, "model_file": None,
            "probe": None, "seconds": None}
    started = time.time()
    try:
        served = [str(model.get("id"))
                  for model in node_get(backend, "/v1/models", timeout).get("data") or []
                  if model.get("id")]
        info["served"] = served
        if not served:
            info["probe"] = "the node serves no model"
            return info
        if backend.model not in served:
            if len(served) == 1:
                info["model"] = served[0]
            else:
                info["probe"] = (f"the settings name {backend.model}, the node serves "
                                 + ", ".join(served))
                return info
        backend.model = info["model"]
        try:
            props = node_get(backend, "/props", timeout)
            info["engine"] = props.get("build_info")
            info["model_file"] = props.get("model_path")
        except ReadError:
            pass  # a node that reads pages but keeps no /props is still a node the run can use
        answer = ask_backend(backend, [probe_png], PROBE_PROMPT, PROBE_ANSWER_TOKENS, timeout)
        read_back = " ".join(answer["text"].split()).upper()
        if PROBE_TEXT in read_back:
            info["probe"] = "ok"
        else:
            info["probe"] = f"the probe picture answered: {answer['text'].strip()[:120]}"
    except ReadError as exc:
        info["probe"] = str(exc)
    except Exception as exc:  # a node that answers oddly is set aside with what it did, not a stack trace
        info["probe"] = f"{type(exc).__name__}: {exc}"
    info["seconds"] = round(time.time() - started, 1)
    return info


def check_engines(backends: list[Backend], timeout: int) -> tuple[list[Backend], dict]:
    """Ask each local node what it serves and to read a probe picture; keep the nodes that read it."""
    nodes = [backend for backend in backends if backend.kind == "local"]
    if not nodes:
        return backends, {}
    work = Path(tempfile.mkdtemp(prefix="eye-probe-"))
    try:
        probe_png = make_probe_picture(work)
        with concurrent.futures.ThreadPoolExecutor(max_workers=len(nodes)) as threads:
            infos = list(threads.map(lambda backend: check_backend(backend, probe_png, timeout), nodes))
    finally:
        for leftover in work.glob("*"):
            leftover.unlink(missing_ok=True)
        work.rmdir()
    report = {backend.name: info for backend, info in zip(nodes, infos)}
    good = [backend for backend in backends
            if backend.kind != "local" or report[backend.name]["probe"] == "ok"]
    return good, report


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


def shrink_page(png: Path, work: Path, max_side: int) -> tuple[Path, list[int]]:
    """The page as it is sent: no larger than the node's picture reader can see, and its measure."""
    from PIL import Image
    with Image.open(png) as picture:
        if max(picture.size) <= max_side:
            return png, [picture.width, picture.height]
        scale = max_side / max(picture.size)
        small = picture.resize((max(1, round(picture.width * scale)),
                                max(1, round(picture.height * scale))), Image.LANCZOS)
        out = work / f"{png.stem}-send.png"
        small.save(out, "PNG")
    return out, [small.width, small.height]


def split_page(png: Path, work: Path) -> tuple[Path, Path]:
    """The page cut into an upper and a lower part that overlap, so a cut answer can be read whole."""
    from PIL import Image
    with Image.open(png) as picture:
        height = picture.height
        middle = height // 2
        edge = max(1, round(height * 0.12)) // 2
        top_path, bottom_path = work / f"{png.stem}-top.png", work / f"{png.stem}-bottom.png"
        picture.crop((0, 0, picture.width, min(height, middle + edge))).save(top_path, "PNG")
        picture.crop((0, max(0, middle - edge), picture.width, height)).save(bottom_path, "PNG")
    return top_path, bottom_path


def join_halves(top: str, bottom: str) -> str:
    """Two overlapping parts of one page, with the lines the overlap answered twice kept once."""
    a = top.splitlines()
    b = bottom.splitlines()
    for size in range(min(len(a), len(b), 60), 0, -1):
        if a[-size:] == b[:size]:
            return "\n".join(a + b[size:]).strip()
    return "\n".join(a + b).strip()


def marker_counts(text: str) -> dict:
    return {name: text.count(mark) for name, mark in MARKERS.items()}


def repetition(text: str) -> float:
    """How much of an answer's letter four-grams are repeats of one another.

    A page's own words are almost all different from one another; a model reading a page it cannot see
    settles into a loop and writes one phrase over and over. The upside-down page this was measured on
    answered 4,916 characters of which all but two lines were one four-syllable phrase repeated: a
    repetition of 0.99 against 0.06 for the same page read the right way up.
    """
    letters = WHITESPACE.sub("", text)
    if len(letters) < 24:
        return 0.0
    grams = range(len(letters) - 3)
    return 1.0 - len({letters[i:i + 4] for i in grams}) / len(grams)


def rambles(text: str, output_tokens: int | None = None) -> bool:
    """Whether an answer is the model writing without the page: a loop, or tokens spent on no words."""
    if repetition(text) > REPETITION_SHARE:
        return True
    return bool(output_tokens) and len(text) * RAMBLE_TOKENS_PER_CHAR < output_tokens


def page_score(text: str, output_tokens: int | None = None) -> int:
    """How much of a page an answer holds: the words it read, less the places it gave up on.

    An answer that is a loop rather than a page is worth nothing however long it is, or its very length
    would win it the comparison against the page read the right way up.
    """
    if rambles(text, output_tokens):
        return NOT_A_PAGE
    return 2 * len(HANGUL.findall(text)) + len(LETTER.findall(text)) - 20 * text.count(MARKERS["unreadable"])


def reads_as_page(text: str, output_tokens: int | None = None) -> bool:
    """Whether an answer holds a page's worth of words, rather than the nothing an upside-down page gets.

    An answer that says what the page holds — a drawing, a seal, a signature, a hand-written line — stands
    however short it is: a page of nothing but a stamp is read, not unread.
    """
    if rambles(text, output_tokens):
        return False
    for name in ("picture", "stamp", "signature", "handwriting"):
        if MARKERS[name] in text:
            return True
    return len(LETTER.findall(text)) >= MIN_PAGE_LETTERS and bool(HANGUL.findall(text))


# ---------------------------------------------------------------- reading one document

def render_pdf_page(pdf: Path, page: int, dpi: int, work: Path) -> Path:
    """One page drawn as a picture; poppler applies the page's own declared rotation here."""
    stem = work / f"p-{page:04d}"
    for old in work.glob(f"{stem.name}*.png"):
        old.unlink()
    _, err = run_tool(["pdftoppm", "-r", str(dpi), "-png", "-f", str(page), "-l", str(page),
                       str(pdf), str(stem)], timeout=240)
    if err:
        raise ReadError(f"pdftoppm: {err}")
    files = sorted(work.glob(f"{stem.name}-*.png"))
    if not files:
        raise ReadError("pdftoppm answered no page")
    return files[0]


def image_to_png(source: Path, work: Path) -> Path:
    """A document that is itself a picture, made into the PNG the engine takes."""
    from PIL import Image
    out = work / "p-0001-1.png"
    with Image.open(source) as picture:
        picture.convert("RGB").save(out, "PNG")
    return out


def page_text(pdf: Path, page: int) -> str:
    """A page's own text layer, as it stands."""
    body, err = run_tool(["pdftotext", "-enc", "UTF-8", "-layout", "-f", str(page), "-l", str(page),
                          str(pdf), "-"], timeout=120)
    if err:
        raise ReadError(f"pdftotext: {err}")
    return (body or "").strip()


def read_page_as_text(row: dict, page: dict, source: Path) -> dict:
    text = page_text(source, page["n"])
    return {"n": page["n"], "method": "pdftotext", "backend": None, "model": None, "dpi": None,
            "declared_rot": page["rot"], "rotation": {"angle": 0, "how": "none"},
            "text": text, "finish": "stop", "truncated": False, "parts": 1,
            "markers": marker_counts(text), "seconds": None,
            "prompt_tokens": None, "output_tokens": None, "sent_px": None,
            "error": None if text else "the text layer held no words"}


def transcribe_picture(pool: BackendPool, shown: Path, work: Path, options: argparse.Namespace,
                       tokens: int, split: bool = True) -> dict:
    """One picture of a page read once: shrunk to what a node sees, asked, and rejoined where it was cut."""
    sent, sent_px = shrink_page(shown, work, options.max_side)
    answer = ask_engine(pool, [sent], TRANSCRIBE_PROMPT, tokens, options.timeout)
    answer["calls"] = 1
    parts = 1
    if split and answer["finish"] == "length":
        # The page outgrew its room: it is read in two overlapping parts and the parts joined.
        top, bottom = split_page(shown, work)
        upper = ask_engine(pool, [top], TRANSCRIBE_PROMPT + "\n" + PART_NOTES["top"],
                           tokens, options.timeout)
        lower = ask_engine(pool, [bottom], TRANSCRIBE_PROMPT + "\n" + PART_NOTES["bottom"],
                           tokens, options.timeout)
        answer = {"text": join_halves(upper["text"], lower["text"]), "finish": lower["finish"],
                  "seconds": round(sum(a["seconds"] or 0 for a in (answer, upper, lower)), 1),
                  "prompt_tokens": sum(a["prompt_tokens"] or 0 for a in (answer, upper, lower)),
                  "output_tokens": sum(a["output_tokens"] or 0 for a in (answer, upper, lower)),
                  "backend": "+".join(sorted({a["backend"] for a in (upper, lower)})),
                  "model": "+".join(sorted({a["model"] for a in (upper, lower)}))}
        answer["calls"] = 3
        parts = 2
    answer["sent_px"] = sent_px
    answer["parts"] = parts
    return answer


def read_turn(pool: BackendPool, png: Path, angle: int, work: Path, options: argparse.Namespace,
              notes: list[str], tokens: int, split: bool) -> tuple[int, dict] | None:
    """One page read standing one way, or nothing and its reason when the node would not answer."""
    try:
        return angle, transcribe_picture(pool, turn_page(png, angle, work), work, options, tokens, split)
    except ReadError as exc:
        notes.append(f"{angle} degrees: {exc}")
        return None




def read_page_as_picture(row: dict, page: dict, source: Path, work: Path, pool: BackendPool,
                         options: argparse.Namespace) -> dict:
    """One page drawn, turned upright and transcribed, with what it could not read said plainly."""
    record = {"n": page["n"], "method": "engine", "backend": None, "model": None, "dpi": options.dpi,
              "declared_rot": page["rot"] or 0, "rotation": None, "text": "", "finish": None,
              "truncated": False, "parts": 1, "markers": {}, "seconds": None,
              "prompt_tokens": None, "output_tokens": None, "sent_px": None, "turns_read": 0,
              "calls": 0, "notes": [], "error": None}
    if row["format"] == IMAGE:
        png = image_to_png(source, work)
    else:
        png = render_pdf_page(source, page["n"], options.dpi, work)

    turned: set[int] = set()

    def ask(angle: int, tokens: int, split: bool) -> tuple[int, dict] | None:
        found = read_turn(pool, png, angle, work, options, record["notes"], tokens, split)
        record["calls"] += found[1]["calls"] if found else 1
        if found:
            turned.add(angle)
        return found

    def whole(angle: int) -> tuple[int, dict] | None:
        """The page read whole at one turn, or kept as its short reading already answered it."""
        short = short_read.get(angle)
        if short is not None and short["finish"] == "stop" and reads_as_page(short["text"],
                                                                              short["output_tokens"]):
            return angle, short
        return ask(angle, options.max_tokens, split=True)

    rotation = detect_rotation(png)
    how = rotation["how"]
    short_read: dict[int, dict] = {}
    if rotation["angle"] is None or rotation["angle"] % 360 != 0:
        # A turn is on the table, so it has to prove itself: the page is read short each way it could
        # stand, and turned only when the turn reads as the better page. The ink alone has turned an
        # upright page upside down and its reading passed for a page.
        # The page as it came is offered first, so a turn wins only by reading strictly better than it.
        wanted = list(rotation["candidates"]) if rotation["angle"] is None else [rotation["angle"]]
        offers = wanted if rotation["angle"] is None else [0] + wanted
        chosen: int | None = None
        best = NOT_A_PAGE
        for offer in offers:
            found = ask(offer, options.probe_tokens, split=False)
            if found is None:
                continue
            short_read[offer] = found[1]
            score = page_score(found[1]["text"], found[1]["output_tokens"])
            if score > best:
                chosen, best = offer, score

        def standing_short(angle: int) -> int:
            read = short_read[angle]
            return page_score(read["text"], read["output_tokens"])
        if chosen is None:
            first = None
        elif rotation["angle"] is None:
            first, how = whole(chosen), "read-both"
        elif standing_short(chosen) >= standing_short(0) * CLEAR_MARGIN + CLEAR_ROOM:
            first, how = whole(chosen), rotation["how"] + "-confirmed"
        else:
            # The turn the ink wanted read no better than the page as it came: it is left as it came.
            first, how = whole(0), rotation["how"] + "-rejected"
    else:
        first = ask(0, options.max_tokens, split=True)
        if first is not None and not reads_as_page(first[1]["text"], first[1]["output_tokens"]):
            # The page answered nothing the way it came: the other way up is tried before it is given up.
            other = ask(180, options.probe_tokens, split=False)
            if other is not None and page_score(other[1]["text"], other[1]["output_tokens"]) >= \
                    page_score(first[1]["text"], first[1]["output_tokens"]) * CLEAR_MARGIN + CLEAR_ROOM:
                whole_turn = ask(180, options.max_tokens, split=True)
                if whole_turn is not None:
                    first, how = whole_turn, rotation["how"] + "+answer"

    record["turns_read"] = len(turned)
    if first is None:
        record["error"] = "; ".join(record["notes"]) or "the page was never read"
        record["rotation"] = rotation
        return record

    angle, answer = first
    if rambles(answer["text"], answer["output_tokens"]):
        # Words the page does not hold are worse than the page left unread: they would be kept as its
        # reading in the Markdown beside the document.
        record["error"] = "the engine wrote past the page"
        record["rotation"] = dict(rotation, angle=angle, how=how)
        record["notes"].append(f"{angle} degrees: {len(answer['text'])} characters from "
                               f"{answer['output_tokens']} tokens")
        return record

    standing = dict(rotation)
    standing["angle"] = angle
    standing["how"] = how
    record["rotation"] = standing
    record.update({"backend": answer["backend"], "model": answer["model"], "text": answer["text"].strip(),
                   "finish": answer["finish"], "truncated": answer["finish"] == "length",
                   "parts": answer["parts"], "markers": marker_counts(answer["text"]),
                   "seconds": answer["seconds"], "prompt_tokens": answer["prompt_tokens"],
                   "output_tokens": answer["output_tokens"], "sent_px": answer["sent_px"]})
    if not record["text"]:
        record["error"] = "the engine answered no words"
    return record


def pages_already_read(path: Path, row: dict, options: argparse.Namespace) -> dict[int, dict]:
    """The pages a document already holds and the run need not ask again: read, whole, and at today's settings."""
    if not path.is_file():
        return {}
    try:
        record = json.loads(path.read_text(encoding="utf-8"))
    except (json.JSONDecodeError, OSError):
        return {}
    source = record.get("source") or {}
    if source.get("bytes") != row.get("bytes") or source.get("mtime") != row.get("mtime"):
        return {}
    settings = record.get("settings") or {}
    if (settings.get("dpi") != options.dpi or settings.get("max_side") != options.max_side
            or settings.get("max_tokens") != options.max_tokens):
        return {}
    return {page["n"]: page for page in record.get("pages") or [] if page.get("error") is None}


def share_record(base: dict, row: dict) -> dict:
    """A byte-identical copy's record: the reading its original already did, under the copy's own name."""
    shared = dict(base)
    shared["doc_id"] = row["doc_id"]
    shared["rel_path"] = row["rel_path"]
    shared["source_path"] = row["source_path"]
    shared["name"] = row["name"]
    shared["read_at"] = now()
    shared["source"] = {"bytes": row.get("bytes"), "mtime": row.get("mtime"), "sha256": row.get("sha256")}
    shared["shared_from"] = {"doc_id": base.get("doc_id"), "rel_path": base.get("rel_path")}
    shared["seconds"] = 0.0
    shared["pages"] = list(base.get("pages") or [])
    return shared


def read_document(row: dict, pool: BackendPool | None, options: argparse.Namespace,
                  hold) -> dict:
    """One document read page by page, as the manifest says it must be.

    `hold` is told each page as it is answered, so a long document shows its progress while it is being
    read rather than only when it ends.
    """
    source = Path(row["source_path"])
    started = time.time()
    record: dict = {
        "read_at": now(),
        "doc_id": row.get("doc_id"),
        "rel_path": row.get("rel_path"),
        "source_path": row.get("source_path"),
        "name": row.get("name"),
        "format": row.get("format"),
        "source": {"bytes": row.get("bytes"), "mtime": row.get("mtime"), "sha256": row.get("sha256")},
        "route": row.get("route"),
        "pages_expected": row.get("pages"),
        "settings": {"dpi": options.dpi, "max_side": options.max_side, "max_tokens": options.max_tokens,
                     "allow_hosted": options.allow_hosted},
        "node": os.uname().nodename,
        "pages": [],
        "status": None,
        "error": None,
    }
    if row.get("route") in ("unsupported", "error"):
        record.update({"status": "error", "error": row.get("error") or f"the route cannot read {row.get('format')}"})
        return record
    if not row.get("page"):
        record.update({"status": "empty", "error": None})
        return record

    held = {} if options.force else pages_already_read(Path(options.pages) / f"{row['doc_id']}.json",
                                                       row, options)
    work = Path(tempfile.mkdtemp(prefix="eye-read-"))

    def keep(answer: dict) -> dict:
        record["pages"].append(answer)
        hold(row, answer)
        return answer

    try:
        for page in row["page"]:
            if page["n"] in held:
                record["pages"].append(held[page["n"]])
                continue
            if page["text_trusted"]:
                try:
                    keep(read_page_as_text(row, page, source))
                except ReadError as exc:
                    keep({"n": page["n"], "method": "pdftotext", "text": "", "markers": {},
                          "error": str(exc)})
                continue
            if pool is None:
                keep({"n": page["n"], "method": "engine", "text": "", "markers": {},
                      "error": "no engine is set up: the settings name no node"})
                continue
            try:
                keep(read_page_as_picture(row, page, source, work, pool, options))
            except ReadError as exc:
                keep({"n": page["n"], "method": "engine", "text": "", "markers": {}, "error": str(exc)})
            except Exception as exc:  # one page must not cost the run its other pages
                keep({"n": page["n"], "method": "engine", "text": "", "markers": {},
                      "error": f"{type(exc).__name__}: {exc}"})
    finally:
        if not options.keep_pages:
            for leftover in work.glob("*"):
                leftover.unlink(missing_ok=True)
            work.rmdir()
        else:
            kept = Path(options.pages) / row["doc_id"]
            kept.mkdir(parents=True, exist_ok=True)
            for kept_file in work.glob("*"):
                kept_file.replace(kept / kept_file.name)

    failed = [page for page in record["pages"] if page.get("error")]
    record["unreadable"] = [{"page": page["n"], "reason": page["error"]} for page in failed]
    record["status"] = "ok" if not failed else ("partial" if len(failed) < len(record["pages"]) else "error")
    record["seconds"] = round(time.time() - started, 1)
    return record


def cmd_read(args: argparse.Namespace) -> int:
    out = Path(os.path.expanduser(args.out)) if args.out else RUNS_ROOT / args.run
    manifest = out / "manifest.jsonl"
    if not manifest.is_file():
        print(f"no manifest at {manifest}; run scan first", file=sys.stderr)
        return 2
    args.pages = str(out / "pages")
    rows = list(load_manifest(manifest).values())
    if args.only:
        needle = args.only.lower()
        rows = [row for row in rows if needle in str(row.get("rel_path", "")).lower()]
    if args.include:
        rows = [row for row in rows if fnmatch.fnmatch(row.get("rel_path", ""), args.include)]
    rows.sort(key=lambda row: row.get("rel_path") or "")
    if args.limit:
        rows = rows[:args.limit]

    # A byte-identical copy is read once: the first row of each sha256 group is read, the rest share it.
    canonical: dict[str, dict] = {}
    to_read: list[dict] = []
    shared_rows: list[tuple[dict, dict]] = []
    for row in rows:
        digest = row.get("sha256")
        if digest and digest in canonical:
            shared_rows.append((row, canonical[digest]))
        else:
            if digest:
                canonical[digest] = row
            to_read.append(row)

    backends, notes = load_backends(args.settings, args.allow_hosted,
                                    [name.strip() for name in args.node.split(",") if name.strip()])
    engine_pages = sum(row.get("engine_pages") or 0 for row in to_read)
    text_pages = sum(row.get("text_pages") or 0 for row in to_read)
    print(f"documents {len(rows)}  pages {sum(row.get('pages') or 0 for row in rows)}  "
          f"as text {text_pages}  by engine {engine_pages}"
          + (f"  shared {len(shared_rows)} copies read once with their originals" if shared_rows else ""))
    print(f"engines: {', '.join(b.name for b in backends) or 'none'}"
          + (f"  dpi {args.dpi}  max side {args.max_side}  tokens {args.max_tokens}" if backends else ""))
    for note in notes:
        print(f"  note: {note}")
    if args.dry_run:
        for row in rows[:20]:
            print(" ", row.get("rel_path"), row.get("route"), row.get("pages"), row.get("engine_pages"))
        return 0
    if not backends and engine_pages:
        print("no engine answers, and pages need one: only the text layers will be read", file=sys.stderr)

    checked: dict[str, dict] = {}
    if backends and engine_pages:
        backends, checked = check_engines(backends, args.timeout)
        for name, info in checked.items():
            if info["probe"] == "ok":
                print(f"  probe {name}: ok — reads as {info['model']}"
                      + (f", {info['engine']}" if info["engine"] else "")
                      + f", {info['seconds']}s")
            else:
                print(f"  probe {name}: set aside — {info['probe']}")
    pool = BackendPool(backends) if (backends or checked) else None

    Path(args.pages).mkdir(parents=True, exist_ok=True)
    log = open(out / "read.log", "a", encoding="utf-8")
    started = time.time()
    read: list[dict] = []
    lock = threading.Lock()

    def hold(row: dict, page: dict) -> None:
        """One line of what a page was read as. Never a word of the page itself."""
        rotation = page.get("rotation") or {}
        with lock:
            log.write(f"{now()}\t{row.get('rel_path')}\t{page.get('n')}\t{page.get('method')}\t"
                      f"{page.get('backend') or '-'}\t{rotation.get('how', '-')}\t{rotation.get('angle', '-')}\t"
                      f"{len(page.get('text') or '')}\t{page.get('calls') or 0}\t"
                      f"{page.get('seconds') or '-'}\t{page.get('error') or ''}\n")
            log.flush()

    def work(row: dict) -> dict:
        try:
            return read_document(row, pool, args, hold)
        except Exception as exc:  # a document that cannot be read is a record, not a stopped run
            return {"doc_id": row.get("doc_id"), "rel_path": row.get("rel_path"), "status": "error",
                    "error": f"{type(exc).__name__}: {exc}", "pages": [], "pages_expected": row.get("pages")}

    try:
        with concurrent.futures.ThreadPoolExecutor(max_workers=max(1, args.jobs)) as pool_threads:
            for index, record in enumerate(pool_threads.map(work, to_read), 1):
                write_json(Path(args.pages) / f"{record['doc_id']}.json", record)
                with lock:
                    read.append(record)
                if index % 10 == 0 or index == len(to_read):
                    print(f"  {index}/{len(to_read)}  {int(time.time() - started)}s")
        # The copies take their share of the reading their originals already did: no page is asked again.
        by_doc = {record["doc_id"]: record for record in read}
        for row, base_row in shared_rows:
            base = by_doc.get(base_row["doc_id"])
            if base is None:
                continue
            record = share_record(base, row)
            write_json(Path(args.pages) / f"{record['doc_id']}.json", record)
            characters = sum(len(page.get("text") or "") for page in record["pages"])
            with lock:
                read.append(record)
                log.write(f"{now()}\t{row.get('rel_path')}\t-\tshared\t{base_row.get('doc_id')}\t-\t-\t"
                          f"{characters}\t0\t0\t\n")
                log.flush()
    finally:
        log.close()

    pages = [page for record in read for page in record.get("pages") or []]
    read_records = [record for record in read if not record.get("shared_from")]
    read_pages = [page for record in read_records for page in record.get("pages") or []]
    summary = {
        "at": now(),
        "root": str(out),
        "node": os.uname().nodename,
        "seconds": round(time.time() - started, 1),
        "documents": len(read),
        "unique_reads": len(read_records),
        "shared_copies": len(read) - len(read_records),
        "by_status": tally(read, "status"),
        "pages": len(pages),
        "by_method": tally(pages, "method"),
        "by_backend": tally([page for page in pages if page.get("backend")], "backend"),
        "by_rotation": tally([{"how": (page.get("rotation") or {}).get("how", "none")} for page in pages], "how"),
        "rotated_pages": sum(1 for page in pages if (page.get("rotation") or {}).get("angle")),
        "truncated_pages": sum(1 for page in pages if page.get("truncated")),
        "pages_read_twice": sum(1 for page in pages if (page.get("turns_read") or 1) > 1),
        "engine_calls": sum(page.get("calls") or 0 for page in read_pages),
        "markers": {name: sum((page.get("markers") or {}).get(name, 0) for page in pages) for name in MARKERS},
        "characters": sum(len(page.get("text") or "") for page in pages),
        "output_tokens": sum(page.get("output_tokens") or 0 for page in pages),
        "engines_checked": checked,
        "engine": pool.report() if pool else {"calls": {}, "set_aside": {}},
        "unreadable_documents": [{"path": record.get("rel_path"), "error": record.get("error")}
                                 for record in read if record.get("status") == "error"][:200],
        "unreadable_pages": [{"path": record.get("rel_path"), "page": item["page"], "reason": item["reason"]}
                             for record in read for item in record.get("unreadable") or []][:500],
    }
    write_json(out / "read-summary.json", summary)

    print(f"\n{summary['documents']} documents, {summary['pages']} pages in {summary['seconds']}s")
    for name in ("by_status", "by_method", "by_backend", "by_rotation"):
        if summary[name]:
            print(f"  {name}: " + ", ".join(f"{k}={v}" for k, v in summary[name].items()))
    print("  markers: " + ", ".join(f"{k}={v}" for k, v in summary["markers"].items()))
    print(f"  rotated {summary['rotated_pages']} pages, read twice {summary['pages_read_twice']}, "
          f"cut and rejoined {summary['truncated_pages']}, {summary['engine_calls']} engine calls, "
          f"{summary['characters']} characters, {summary['output_tokens']} output tokens"
          + (f", {summary['shared_copies']} copies shared their originals' reading"
             if summary["shared_copies"] else ""))
    if summary["engine"].get("set_aside"):
        print(f"  set aside: " + ", ".join(f"{k} ({v})" for k, v in summary["engine"]["set_aside"].items()))
    print(f"wrote {args.pages}\nwrote {out / 'read-summary.json'}")
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    commands = parser.add_subparsers(dest="command", required=True)

    scan = commands.add_parser("scan", help="list a folder's documents and classify each one")
    scan.add_argument("--root", required=True, help="the folder holding the documents")
    scan.add_argument("--out", help="where the manifest goes (default the run folder below)")
    scan.add_argument("--run", default="default", help="the run folder under ~/.local/share/bmo/data/eye/transcribe")
    scan.add_argument("--jobs", type=int, default=min(8, (os.cpu_count() or 4)), help="documents at a time")
    scan.add_argument("--include", help="only documents whose name or relative path matches this glob")
    scan.add_argument("--only", help="only documents whose path holds this text")
    scan.add_argument("--limit", type=int, help="stop after this many documents")
    scan.add_argument("--force", action="store_true", help="re-scan documents the manifest already holds")
    scan.add_argument("--dry-run", action="store_true", help="list what would be scanned and stop")
    scan.set_defaults(func=cmd_scan)

    read = commands.add_parser("read", help="read a scanned folder's documents page by page")
    read.add_argument("--out", help="the run folder holding the manifest (default the run below)")
    read.add_argument("--run", default="default", help="the run folder under ~/.local/share/bmo/data/eye/transcribe")
    read.add_argument("--jobs", type=int, default=min(8, (os.cpu_count() or 4)), help="documents at a time")
    read.add_argument("--include", help="only documents whose relative path matches this glob")
    read.add_argument("--only", help="only documents whose path holds this text")
    read.add_argument("--limit", type=int, help="stop after this many documents")
    read.add_argument("--force", action="store_true", help="read every page again, keeping no earlier answer")
    read.add_argument("--dry-run", action="store_true", help="list what would be read and write nothing")
    read.add_argument("--settings", default=DEFAULT_SETTINGS, help="the settings naming the engine nodes")
    read.add_argument("--node", default="", help="only these nodes, by name, comma separated")
    read.add_argument("--allow-hosted", action="store_true",
                      help="let the hosted backend read a page when no node does: its words leave this machine")
    read.add_argument("--dpi", type=int, default=DEFAULT_DPI, help="the resolution a page is drawn at")
    read.add_argument("--max-side", type=int, default=DEFAULT_MAX_SIDE,
                      help="the longest side of the picture a node is sent")
    read.add_argument("--max-tokens", type=int, default=DEFAULT_MAX_TOKENS, help="the room a page's answer is given")
    read.add_argument("--probe-tokens", type=int, default=DEFAULT_PROBE_TOKENS,
                      help="the room a page's way up is tried out in, before it is read whole")
    read.add_argument("--timeout", type=int, default=DEFAULT_TIMEOUT, help="how long one call to a node is waited for")
    read.add_argument("--keep-pages", action="store_true",
                      help="keep the pictures a page was drawn as, under the run folder")
    read.set_defaults(func=cmd_read)

    args = parser.parse_args(argv)
    return args.func(args)


if __name__ == "__main__":
    sys.exit(main())
