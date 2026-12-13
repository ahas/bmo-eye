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
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import tomllib
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

PDF = "pdf"
IMAGE = "image"
OFFICE = "office"
UNSUPPORTED = "unsupported"
IMAGE_SUFFIXES = {".png", ".jpg", ".jpeg", ".tif", ".tiff", ".bmp", ".webp", ".gif"}
# Word processors, spreadsheets, slides and Hangul documents: LibreOffice turns each into a PDF, whose own
# text layer is the document's text (the Hangul filters are H2Orestart's).
OFFICE_SUFFIXES = {".doc", ".docx", ".xls", ".xlsx", ".ppt", ".pptx", ".hwp", ".hwpx",
                   ".odt", ".ods", ".odp", ".rtf"}
# The OOXML formats a password turns into an OLE container instead of a zip.
OOXML_SUFFIXES = {".docx", ".xlsx", ".pptx"}
OLE_MAGIC = bytes.fromhex("d0cf11e0a1b11ae1")
DRM_MAGIC = b"SCDSA"
CONVERT_TIMEOUT = 300      # a document is given this long to become a PDF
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
        kind = "password" if err and "password" in err.lower() else "broken"
        return {"status": "error", "error": f"pdfinfo: {err}", "error_kind": kind, "pages": 0, "page": []}
    fields = pdf_fields(head)
    try:
        pages = int(fields.get("Pages", "0"))
    except ValueError:
        pages = 0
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
    """A picture file's pages: one, or one per frame of a multi-page TIFF."""
    try:
        from PIL import Image
    except ImportError:
        return {"status": "error", "error": "no image reader", "error_kind": "broken", "pages": 1, "page": []}
    rows = []
    try:
        with Image.open(path) as picture:
            made_by = picture.format
            for frame in range(getattr(picture, "n_frames", 1)):
                picture.seek(frame)
                width, height = picture.size
                dpi = picture.info.get("dpi") or (0, 0)
                x_dpi = int(dpi[0]) if dpi and dpi[0] else 150
                y_dpi = int(dpi[1]) if len(dpi) > 1 and dpi[1] else x_dpi
                in_w, in_h = width / x_dpi, height / y_dpi
                rows.append(page_row(frame + 1, round(in_w * 72, 2), round(in_h * 72, 2), 0, 0, 1,
                                     in_w * in_h, min(x_dpi, y_dpi)))
    except Exception as exc:
        return {"status": "error", "error": f"image: {type(exc).__name__}: {exc}", "error_kind": "broken",
                "pages": 1, "page": []}
    return {
        "status": "ok",
        "error": None,
        "pages": len(rows),
        "page": rows,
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
    if suffix in OFFICE_SUFFIXES:
        return OFFICE
    return UNSUPPORTED


def readable_suffix(suffix: str) -> bool:
    return suffix == ".pdf" or suffix in IMAGE_SUFFIXES or suffix in OFFICE_SUFFIXES


def lock_of(path: Path) -> str | None:
    """Why a file cannot be opened at all, from its first bytes: a DRM wrapper, or a password on an Office file."""
    try:
        with open(path, "rb") as handle:
            head = handle.read(8)
    except OSError:
        return None
    if head.startswith(DRM_MAGIC):
        return "drm-scdsa"
    if path.suffix.lower() in OOXML_SUFFIXES and head == OLE_MAGIC:
        return "password"
    return None


_converters = threading.local()


def converter_profile(run_dir: Path) -> Path:
    """This thread's own LibreOffice profile: two conversions cannot share one."""
    profile = getattr(_converters, "profile", None)
    if profile is None:
        profile = run_dir / "lo-profiles" / f"w{threading.get_ident()}"
        profile.mkdir(parents=True, exist_ok=True)
        _converters.profile = profile
    return profile


def convert_office(source: Path, target: Path, run_dir: Path) -> str | None:
    """The document turned into a PDF at `target` by LibreOffice, or the reason it was not."""
    if target.is_file():
        return None
    target.parent.mkdir(parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix="eye-convert-"))
    try:
        # The file is copied under a plain name: the converter names its answer after its input.
        plain = work / f"in{source.suffix.lower()}"
        plain.write_bytes(source.read_bytes())
        env = dict(os.environ, SAL_DISABLESKIA="1")
        argv = ["soffice", f"-env:UserInstallation={converter_profile(run_dir).as_uri()}", "--headless",
                "--norestore", "--convert-to", "pdf", "--outdir", str(work), str(plain)]
        try:
            done = subprocess.run(argv, capture_output=True, timeout=CONVERT_TIMEOUT, env=env, cwd=work)
        except (OSError, subprocess.TimeoutExpired) as exc:
            return f"soffice: {type(exc).__name__}: {exc}"
        made = work / "in.pdf"
        if not made.is_file():
            said = [line.strip() for line in (done.stderr + done.stdout).decode("utf-8", "replace").splitlines()
                    if line.strip()]
            return "soffice made no PDF" + (f": {said[0][:200]}" if said else "")
        shutil.move(str(made), str(target))
        return None
    finally:
        for leftover in work.glob("*"):
            leftover.unlink(missing_ok=True)
        work.rmdir()


def scan_one(path: Path, root: Path, run_dir: Path) -> dict:
    started = time.time()
    row: dict = {"scanned_at": now()}
    try:
        stat = path.stat()
    except OSError as exc:
        stat = None
        row["status"] = "error"
        row["error"] = f"stat: {type(exc).__name__}: {exc}"
        row["error_kind"] = "broken"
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

    sha = None
    if kind != UNSUPPORTED and row.get("bytes"):
        try:
            sha = sha256_of(path)
        except OSError as exc:
            row["error"] = f"sha256: {type(exc).__name__}"
    row["sha256"] = sha

    # One document that cannot be read must not stop a run through a whole folder.
    converted = None
    try:
        locked = lock_of(path) if kind != UNSUPPORTED and stat else None
        if kind == UNSUPPORTED:
            inspection = {"status": row.get("status", "ok"), "error": row.get("error"),
                          "error_kind": row.get("error_kind") or "unsupported-format",
                          "pages": 0, "page": []}
        elif locked:
            inspection = {"status": "error", "error": locked, "error_kind": locked, "pages": 0, "page": []}
        elif kind == PDF:
            inspection = inspect_pdf(path)
        elif kind == OFFICE:
            converted = run_dir / "converted" / f"{sha}.pdf" if sha else None
            if converted is None:
                inspection = {"status": "error", "error": "the file is empty", "error_kind": "broken",
                              "pages": 0, "page": []}
            else:
                why = convert_office(path, converted, run_dir)
                if why:
                    inspection = {"status": "error", "error": why, "error_kind": "convert-failed",
                                  "pages": 0, "page": []}
                    converted = None
                else:
                    inspection = inspect_pdf(converted)
                    # The text of a converted document is the document's own, however little a slide holds.
                    for page in inspection["page"]:
                        if page["text_chars"] > 0:
                            page["text_trusted"], page["text_note"] = True, ""
        else:
            inspection = inspect_image_file(path)
    except Exception as exc:
        inspection = {"status": "error", "error": f"{type(exc).__name__}: {exc}", "error_kind": "broken",
                      "pages": 0, "page": []}

    route, layer, engine_pages = route_of(kind, inspection["pages"], inspection["page"])
    status = inspection["status"] if "status" not in row else row["status"]
    if status == "error":
        route, layer, engine_pages = "error", "none", 0
    row.update({
        "status": status,
        "error": inspection.get("error") or row.get("error"),
        "error_kind": inspection.get("error_kind") or row.get("error_kind"),
        "converted": str(converted) if converted else None,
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
    row["doc_id"] = hashlib.sha1(str(path).encode("utf-8")).hexdigest()[:16]
    row["scan_ms"] = int((time.time() - started) * 1000)
    return row


def walk_documents(root: Path, include: str | None) -> list[Path]:
    found: list[Path] = []
    for dirpath, dirnames, filenames in os.walk(root):
        dirnames[:] = sorted(name for name in dirnames if not name.startswith("."))
        for name in sorted(filenames):
            if name.startswith((".", "~$")):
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
    if old.get("format") != kind_of(path):
        return False
    if old.get("converted") and not Path(old["converted"]).is_file():
        return False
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

    no_way = tally([{"suffix": path.suffix.lower() or "(none)"} for path in paths
                    if not readable_suffix(path.suffix.lower())], "suffix")
    if no_way:
        print("no way to read: " + ", ".join(f"{suffix} x{count}" for suffix, count in no_way.items()))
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
            return scan_one(path, root, out)
        except Exception as exc:
            return {"source_path": str(path), "rel_path": split_rel(root, path).as_posix(),
                    "status": "error", "error": f"{type(exc).__name__}: {exc}",
                    "pages": 0, "page": [], "route": "error", "text_layer": "none",
                    "engine_pages": 0, "format": kind_of(path), "doc_id": None, "error_kind": "broken"}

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
        "by_extension": tally(ordered, "suffix"),
        "no_way_to_read": no_way,
        "by_error_kind": tally([r for r in ordered if r.get("error_kind")], "error_kind"),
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
SET_ASIDE_SECONDS = 600    # how long the run leaves such a node alone before it asks it once more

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

MARKS_PROMPT = """The printed text of this page of a Korean construction safety document is already extracted. Look only at what is not printed text, and list each such thing on its own line:
  {handwriting} for handwriting, then what the handwriting says
  {signature} for a signature
  {stamp} for a stamp or seal
  {picture} for a picture, drawing or diagram, with one line saying what it shows
Do not repeat any printed text. If the page holds none of these, answer with the single word NONE.""".format(**MARKERS)
MARKS_TOKENS = 1024        # the room a page's marks are given: a handful of lines

PART_NOTES = {
    "top": "Only the top of the page is shown; transcribe what stands on it and stop.",
    "bottom": "Only the bottom of the page is shown; transcribe what stands on it.",
}

HANGUL = re.compile(r"[가-힯]")
LETTER = re.compile(r"[가-힯A-Za-z0-9]")
MIN_PAGE_LETTERS = 24  # a page answering fewer letters than this answered nothing, in either way up


class ReadError(Exception):
    """A page the run cannot answer, with the reason a person can read and the calls it cost."""

    def __init__(self, message: str, calls: int = 1):
        super().__init__(message)
        self.calls = calls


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
    """The engines a run may ask, one page at a time on each; a node that keeps failing is left alone for a while."""

    def __init__(self, backends: list[Backend]):
        self._backends = backends
        self._idle = collections.deque(backends)
        self._cond = threading.Condition()
        self._failures = {backend.name: 0 for backend in backends}
        self._setaside: dict[str, tuple[str, float]] = {}
        self._times_aside: collections.Counter = collections.Counter()
        self._calls: collections.Counter = collections.Counter()
        self._seconds: collections.Counter = collections.Counter()
        self._tokens_out: collections.Counter = collections.Counter()

    def size(self, kind: str = "local") -> int:
        return sum(1 for backend in self._backends if backend.kind == kind)

    def _resting(self, name: str) -> bool:
        """Whether a node is still set aside; one whose time is up gets a single failure's worth of patience."""
        held = self._setaside.get(name)
        if held is None:
            return False
        if time.time() < held[1]:
            return True
        del self._setaside[name]
        self._failures[name] = SET_ASIDE_AFTER - 1
        return False

    def acquire(self, wait: int = 900, kind: str = "local") -> Backend | None:
        """An engine of this kind no other thread holds, or None where none is named or none came free in `wait`."""
        deadline = time.time() + wait
        with self._cond:
            while True:
                if not any(backend.kind == kind for backend in self._backends):
                    return None
                for backend in list(self._idle):
                    if backend.kind == kind and not self._resting(backend.name):
                        self._idle.remove(backend)
                        return backend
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
                    self._setaside[backend.name] = ((reason or "failed")[:200], time.time() + SET_ASIDE_SECONDS)
                    self._times_aside[backend.name] += 1
            self._idle.append(backend)
            self._cond.notify_all()

    def report(self) -> dict:
        with self._cond:
            return {"calls": dict(self._calls), "seconds": {k: round(v, 1) for k, v in self._seconds.items()},
                    "output_tokens": dict(self._tokens_out), "failures": dict(self._failures),
                    "set_aside": {name: held[0] for name, held in self._setaside.items()},
                    "times_set_aside": dict(self._times_aside)}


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
               timeout: int, kind: str = "local") -> dict:
    """One picture read by the first engine of this kind that answers it, trying the others as each fails.

    The hosted backend is asked only where the caller names it: its words leave this machine.
    """
    last: str | None = None
    for _ in range(max(1, pool.size(kind))):
        backend = pool.acquire(timeout * 3, kind)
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
    raise ReadError(last or f"no {kind} engine answered: none is named, every one is set aside, or none came free")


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


def split_page(png: Path, work: Path, count: int = 2) -> list[Path]:
    """The page cut into `count` parts from the top down, each overlapping its neighbours by a tenth of the page."""
    from PIL import Image
    with Image.open(png) as picture:
        height = picture.height
        edge = max(1, round(height * 0.12)) // 2
        parts = []
        for index in range(count):
            top = max(0, round(height * index / count) - edge)
            bottom = min(height, round(height * (index + 1) / count) + edge)
            path = work / f"{png.stem}-{count}of{index + 1}.png"
            picture.crop((0, top, picture.width, bottom)).save(path, "PNG")
            parts.append(path)
    return parts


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
    repetition of 0.99 against 0.06 for the same page read the right way up. Only letters and digits are
    counted: a table's bars, dashes and empty cells repeat on every honest page and say nothing of a loop.
    """
    letters = "".join(LETTER.findall(text))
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


def image_to_png(source: Path, work: Path, frame: int = 1) -> Path:
    """A document that is itself a picture, made into the PNG the engine takes; a TIFF's frame is one page."""
    from PIL import Image
    out = work / f"p-{frame:04d}-1.png"
    with Image.open(source) as picture:
        picture.seek(frame - 1)
        picture.convert("RGB").save(out, "PNG")
    return out


def page_text(pdf: Path, page: int) -> str:
    """A page's own text layer, as it stands."""
    body, err = run_tool(["pdftotext", "-enc", "UTF-8", "-layout", "-f", str(page), "-l", str(page),
                          str(pdf), "-"], timeout=120)
    if err:
        raise ReadError(f"pdftotext: {err}")
    return (body or "").strip()


def mark_lines(text: str) -> list[str]:
    """The lines of an answer that open with a mark of what is not printed text."""
    opening = tuple(MARKERS[name] for name in ("handwriting", "signature", "stamp", "picture"))
    return [line.strip() for line in text.splitlines() if line.strip().startswith(opening)]


def read_marks(pool: BackendPool, source: Path, page: dict, work: Path, options: argparse.Namespace) -> dict:
    """What a text page's pictures hold that is not printed text, asked of the engine; the text itself stays."""
    png = render_pdf_page(source, page["n"], options.dpi, work)
    sent, _ = shrink_page(png, work, options.max_side)
    answer = ask_engine(pool, [sent], MARKS_PROMPT, min(options.max_tokens, MARKS_TOKENS), options.timeout)
    if rambles(answer["text"], answer["output_tokens"]):
        raise ReadError("the marks answer was a loop")
    return {"marks": mark_lines(answer["text"]), "backend": answer["backend"], "model": answer["model"],
            "seconds": answer["seconds"], "output_tokens": answer["output_tokens"]}


def read_page_as_text(row: dict, page: dict, source: Path, work: Path, pool: BackendPool | None,
                      options: argparse.Namespace) -> dict:
    """A text layer taken as it stands; where a picture lies on the page, the engine reads its marks beside it."""
    text = page_text(source, page["n"])
    record = {"n": page["n"], "method": "pdftotext", "backend": None, "model": None, "dpi": None,
              "declared_rot": page["rot"], "rotation": {"angle": 0, "how": "none"},
              "text": text, "finish": "stop", "truncated": False, "parts": 1,
              "markers": marker_counts(text), "seconds": None,
              "prompt_tokens": None, "output_tokens": None, "sent_px": None,
              "marks": [], "marks_error": None, "calls": 0,
              "error": None if text else "the text layer held no words"}
    if not (page.get("images") or 0) or pool is None:
        if (page.get("images") or 0) and pool is None:
            record["marks_error"] = "no engine is set up: the settings name no node"
        return record
    record["calls"] = 1
    try:
        found = read_marks(pool, source, page, work, options)
    except ReadError as exc:
        record["marks_error"] = str(exc)[:200]
        return record
    record.update({"marks": found["marks"], "backend": found["backend"], "model": found["model"],
                   "seconds": found["seconds"], "output_tokens": found["output_tokens"], "dpi": options.dpi,
                   "markers": marker_counts(text + "\n" + "\n".join(found["marks"]))})
    return record


class Reading(dict):
    """One picture's answer: its text, how many calls it took, and the tokens of the calls that wrote it."""


def new_reading() -> Reading:
    return Reading(text="", finish="stop", seconds=0.0, prompt_tokens=0, output_tokens=0, cut_tokens=0,
                   calls=0, parts=0, backend="", model="", sent_px=None)


def merge_reading(into: Reading, part: dict, text_of_part: str | None = None) -> None:
    """Fold one called answer into a reading; a part's tokens count toward the reading that used its words."""
    into["seconds"] = round(into["seconds"] + (part.get("seconds") or 0), 1)
    into["prompt_tokens"] += part.get("prompt_tokens") or 0
    into["output_tokens"] += part.get("output_tokens") or 0
    into["cut_tokens"] += part.get("cut_tokens") or 0
    into["calls"] += part.get("calls") or 1
    into["parts"] += part.get("parts") or 1
    into["backend"] = "+".join(sorted(set(filter(None, into["backend"].split("+") + [part["backend"]]))))
    into["model"] = "+".join(sorted(set(filter(None, into["model"].split("+") + [part["model"]]))))
    if part.get("finish") == "length":
        into["finish"] = "length"
    if into["sent_px"] is None:
        into["sent_px"] = part.get("sent_px")


def part_note(index: int, count: int) -> str:
    if count == 2:
        return PART_NOTES["top" if index == 0 else "bottom"]
    return (f"Only part {index + 1} of {count} of the page, from the top down, is shown; "
            "transcribe what stands on it and stop.")


def read_in_parts(pool: BackendPool, shown: Path, work: Path, options: argparse.Namespace, tokens: int,
                  count: int, kind: str, depth: int = 1) -> Reading:
    """One picture read as overlapping parts and rejoined; a part cut at its room is read again in two."""
    reading = new_reading()
    text = ""
    for index, piece in enumerate(split_page(shown, work, count)):
        sent, sent_px = shrink_page(piece, work, options.max_side)
        try:
            answer = ask_engine(pool, [sent], TRANSCRIBE_PROMPT + "\n" + part_note(index, count), tokens,
                                options.timeout, kind)
        except ReadError as exc:
            exc.calls += reading["calls"]
            raise
        answer.update(calls=1, parts=1, sent_px=sent_px)
        if rambles(answer["text"], answer["output_tokens"]):
            # A part that is a loop makes the page a loop; the other parts are not asked.
            merge_reading(reading, answer)
            reading.update(text=answer["text"], output_tokens=answer["output_tokens"])
            return reading
        if answer["finish"] == "length" and depth > 0:
            # The part outgrew its room: it is read in two, and the cut answer's tokens are kept apart
            # so the judgement of the words rests on the calls that wrote them.
            try:
                inner = read_in_parts(pool, piece, work, options, tokens, 2, kind, depth - 1)
            except ReadError as exc:
                exc.calls += reading["calls"] + 1
                raise
            reading["seconds"] = round(reading["seconds"] + (answer["seconds"] or 0), 1)
            reading["cut_tokens"] += answer["output_tokens"] or 0
            reading["calls"] += 1
            merge_reading(reading, inner)
            part_text = inner["text"]
        else:
            merge_reading(reading, answer)
            part_text = answer["text"]
        text = join_halves(text, part_text) if index else part_text.strip()
    reading["text"] = text
    return reading


def transcribe_picture(pool: BackendPool, shown: Path, work: Path, options: argparse.Namespace,
                       tokens: int, way: str, kind: str = "local") -> Reading:
    """One picture of a page read one way: whole in one call, or in overlapping parts joined."""
    if way == "parts2":
        return read_in_parts(pool, shown, work, options, tokens, 2, kind)
    if way == "strips4":
        return read_in_parts(pool, shown, work, options, tokens, 4, kind)
    sent, sent_px = shrink_page(shown, work, options.max_side)
    answer = ask_engine(pool, [sent], TRANSCRIBE_PROMPT, tokens, options.timeout, kind)
    reading = new_reading()
    answer.update(calls=1, parts=1, sent_px=sent_px)
    merge_reading(reading, answer)
    reading["text"] = answer["text"]
    return reading


def verdict_of(answer: dict, way: str) -> str:
    if rambles(answer["text"], answer["output_tokens"]):
        return "loop"
    return "cut" if answer["finish"] == "length" else "page"


def alternate_angles(rotation: dict, angle: int) -> list[int]:
    """The other ways up the page could stand: the turns the ink offered that were not chosen, else the half turn."""
    others = [candidate for candidate in rotation.get("candidates") or [] if candidate != angle]
    return others or [(angle + 180) % 360]


def read_page_as_picture(row: dict, page: dict, source: Path, work: Path, pool: BackendPool,
                         options: argparse.Namespace) -> dict:
    """One page drawn, turned upright and transcribed, with what it could not read said plainly.

    A way that gives no page is followed by the next, and only a page every way failed is left unread.
    """
    record = {"n": page["n"], "method": "engine", "backend": None, "model": None, "dpi": options.dpi,
              "declared_rot": page["rot"] or 0, "rotation": None, "text": "", "finish": None,
              "truncated": False, "parts": 1, "markers": {}, "seconds": None,
              "prompt_tokens": None, "output_tokens": None, "cut_tokens": 0, "sent_px": None, "turns_read": 0,
              "calls": 0, "ways": [], "notes": [], "error": None}
    if row["format"] == IMAGE:
        png = image_to_png(source, work, page["n"])
    else:
        png = render_pdf_page(source, page["n"], options.dpi, work)

    turned: set[int] = set()

    def attempt(angle: int, way: str, kind: str = "local") -> tuple[int, Reading] | None:
        """One way of reading the page standing one way up, kept in the page's record whatever came of it."""
        tokens = options.probe_tokens if way == "short" else options.max_tokens
        entry = {"way": way, "angle": angle, "kind": kind, "calls": 0, "characters": 0,
                 "output_tokens": 0, "cut_tokens": 0, "finish": None, "seconds": 0.0, "verdict": None}
        record["ways"].append(entry)
        try:
            answer = transcribe_picture(pool, turn_page(png, angle, work), work, options, tokens, way, kind)
        except ReadError as exc:
            entry.update(calls=exc.calls, verdict="no answer", reason=str(exc)[:200])
            record["calls"] += exc.calls
            record["notes"].append(f"{angle} degrees, {way}: {exc}")
            return None
        entry.update(calls=answer["calls"], characters=len(answer["text"]), output_tokens=answer["output_tokens"],
                     cut_tokens=answer["cut_tokens"], finish=answer["finish"], seconds=answer["seconds"],
                     parts=answer["parts"], verdict=verdict_of(answer, way))
        record["calls"] += answer["calls"]
        turned.add(angle)
        return angle, answer

    short_read: dict[int, Reading] = {}

    def first_read(angle: int) -> tuple[int, Reading] | None:
        """The page read in its first way at one turn, or kept as its short reading where that stood as a page."""
        short = short_read.get(angle)
        if short is not None and short["finish"] == "stop" and reads_as_page(short["text"],
                                                                              short["output_tokens"]):
            return angle, short
        return attempt(angle, "parts2")

    def standing_short(angle: int) -> int:
        read = short_read[angle]
        return page_score(read["text"], read["output_tokens"])

    rotation = detect_rotation(png)
    how = rotation["how"]
    settled = rotation["angle"] or 0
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
            found = attempt(offer, "short")
            if found is None:
                continue
            short_read[offer] = found[1]
            score = page_score(found[1]["text"], found[1]["output_tokens"])
            if score > best:
                chosen, best = offer, score
        if chosen is None:
            first = None
        elif rotation["angle"] is None:
            settled = chosen
            first, how = first_read(chosen), "read-both"
        elif standing_short(chosen) >= standing_short(0) * CLEAR_MARGIN + CLEAR_ROOM:
            settled = chosen
            first, how = first_read(chosen), rotation["how"] + "-confirmed"
        else:
            # The turn the ink wanted read no better than the page as it came: it is left as it came.
            settled = 0
            first, how = first_read(0), rotation["how"] + "-rejected"
    else:
        first = attempt(0, "parts2")
        if first is not None and not reads_as_page(first[1]["text"], first[1]["output_tokens"]):
            # The page answered nothing the way it came: the other way up is tried before it is given up.
            other = attempt(180, "short")
            if other is not None and page_score(other[1]["text"], other[1]["output_tokens"]) >= \
                    page_score(first[1]["text"], first[1]["output_tokens"]) * CLEAR_MARGIN + CLEAR_ROOM:
                settled = 180
                whole_turn = attempt(180, "parts2")
                if whole_turn is not None:
                    first, how = whole_turn, rotation["how"] + "+answer"

    def stands(found: tuple[int, Reading] | None) -> bool:
        return found is not None and bool(found[1]["text"].strip()) and not rambles(
            found[1]["text"], found[1]["output_tokens"])

    def complete(found: tuple[int, Reading] | None) -> bool:
        return stands(found) and found[1]["finish"] != "length"

    if not complete(first):
        # The first way gave no whole page: each other way is tried, and the page is left unread only when all
        # fail. An answer cut at its room is kept as the reading only when no way reads the page whole.
        fallback = (first, how) if stands(first) else None
        angle = first[0] if first is not None else settled
        steps = [(angle, "parts2", "local"), (angle, "whole", "local")]
        steps += [(alternate, "whole", "local") for alternate in alternate_angles(rotation, angle)]
        steps.append((angle, "strips4", "local"))
        if options.allow_hosted:
            steps.append((angle, "whole", "hosted"))
        tried = {(entry["angle"], entry["way"], entry["kind"]) for entry in record["ways"]
                 if entry["way"] != "short"}
        for step in steps:
            if step in tried:
                continue
            tried.add(step)
            found = attempt(*step)
            if not stands(found):
                continue
            label = f"{how}+{step[1]}" + ("" if step[0] == angle else f"@{step[0]}")
            if complete(found):
                first, how = found, label
                break
            if fallback is None or len(found[1]["text"]) > len(fallback[0][1]["text"]):
                fallback = (found, label)
        else:
            first, how = fallback if fallback is not None else (None, how)

    record["turns_read"] = len(turned)
    if not stands(first):
        said = [f"{entry['way']}@{entry['angle']}" + ("/" + entry["kind"] if entry["kind"] != "local" else "")
                + f" {entry['verdict']}" for entry in record["ways"] if entry["way"] != "short"]
        record["error"] = ("the engine wrote past the page" if any(
            entry["verdict"] == "loop" for entry in record["ways"]) else "the page was never read") \
            + (": " + "; ".join(said) if said else "")
        record["rotation"] = dict(rotation, angle=settled, how=how)
        return record

    angle, answer = first
    record["rotation"] = dict(rotation, angle=angle, how=how)
    record.update({"backend": answer["backend"], "model": answer["model"], "text": answer["text"].strip(),
                   "finish": answer["finish"], "truncated": answer["finish"] == "length",
                   "parts": answer["parts"], "markers": marker_counts(answer["text"]),
                   "seconds": answer["seconds"], "prompt_tokens": answer["prompt_tokens"],
                   "output_tokens": answer["output_tokens"], "cut_tokens": answer["cut_tokens"],
                   "sent_px": answer["sent_px"]})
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
    pictured = {page["n"] for page in row.get("page") or [] if (page.get("images") or 0) > 0}
    # A text page a picture lies on is held only once its marks were asked, as the reading today does.
    # A page every way failed on is asked again only where the engines are not the ones that failed on it.
    same_engines = not getattr(options, "retry_unread", False) and getattr(options, "engine_key", None)
    return {page["n"]: page for page in record.get("pages") or []
            if (page.get("error") is None or (same_engines and page.get("unread_with") == options.engine_key))
            and not (page.get("method") == "pdftotext" and page["n"] in pictured and "marks" not in page)}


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
    source = Path(row.get("converted") or row["source_path"])
    started = time.time()
    record: dict = {
        "read_at": now(),
        "doc_id": row.get("doc_id"),
        "rel_path": row.get("rel_path"),
        "source_path": row.get("source_path"),
        "converted": bool(row.get("converted")),
        "name": row.get("name"),
        "suffix": row.get("suffix"),
        "format": row.get("format"),
        "error_kind": row.get("error_kind"),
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

    kept = Path(options.pages) / f"{row['doc_id']}.json"
    held = {} if options.force else pages_already_read(kept, row, options)
    work = Path(tempfile.mkdtemp(prefix="eye-read-"))

    def keep(answer: dict) -> dict:
        if answer.get("error") and answer.get("method") == "engine":
            answer["unread_with"] = getattr(options, "engine_key", None)
        record["pages"].append(answer)
        hold(row, answer)
        # The record stands on disk after every page, so a run cut short asks no page it already answered.
        write_json(kept, dict(record, status="reading"))
        return answer

    try:
        for page in row["page"]:
            if page["n"] in held:
                record["pages"].append(held[page["n"]])
                continue
            if page["text_trusted"]:
                try:
                    keep(read_page_as_text(row, page, source, work, pool, options))
                except ReadError as exc:
                    keep({"n": page["n"], "method": "pdftotext", "text": "", "markers": {},
                          "error": str(exc)})
                except Exception as exc:  # a page's marks must not cost the document its other pages
                    keep({"n": page["n"], "method": "pdftotext", "text": "", "markers": {},
                          "error": f"{type(exc).__name__}: {exc}"})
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
    record["marks_unread"] = [{"page": page["n"], "reason": page["marks_error"]}
                              for page in record["pages"] if page.get("marks_error")]
    record["status"] = "ok" if not failed else ("partial" if len(failed) < len(record["pages"]) else "error")
    record["seconds"] = round(time.time() - started, 1)
    return record


# ---------------------------------------------------------------- context correction

# What the reading note says to its Korean reader stands in its own file, one sentence to a key.
MESSAGES = json.loads(Path(__file__).with_name("transcribe-ko.json").read_text(encoding="utf-8"))


def say(key: str, **fields) -> str:
    return MESSAGES[key].format(**fields)


TERMS_FILE = Path(__file__).with_name("riskplan-terms.txt")
CORRECTION_OPEN = MESSAGES["correction.open"]
CORRECTION_CLOSE = MESSAGES["correction.close"]
CORRECT_TOKENS = 1024      # the room a page's list of corrections is given
CHANGED_SYLLABLES = 2      # a correction changes at most this many syllables of the phrase it names
OTHER_WORDS = 80           # the words of a document's other pages the engine is shown

CORRECT_PROMPT = """You check one page of a transcription of a Korean construction safety document. A model read the page from a scanned picture, so a few syllables may be misread. Propose a correction only where a word is plainly a misreading of a term used in this kind of document, judged by the term list and by the other pages of the same document.

Document: {name} (folder: {category})
Known terms of this kind of document: {terms}
Words that appear two or more times on the other pages of this document: {words}

Rules:
- "from" is copied from the page exactly as it is written, and includes the neighbouring word or two that show the case. Never give a bare word that could stand correctly elsewhere on the page.
- "to" differs from "from" only in the misread syllables: keep every space and every other letter as written. Change at most two syllables of the phrase. Never change a number, a date, a Latin letter, a person's name or a mark such as {mark}.
- A listed term may be misread as a word that looks or sounds alike (for example {misread_example}). Propose a correction only when the page's own words make the misreading plain, and then choose the term that differs from the misread word in the fewest syllables (a term that sounds or looks nearly the same), never a different term that merely fits the topic.
- Leave a word alone when it is a real word that fits its place in its sentence. Everyday Korean function words such as {function_examples} are usually correct: "{kept}" is correct Korean, while a word of the same shape in front of a work that is installed or taken down is a misread term.
- Answer with JSON only: {{"corrections": [{{"from": "...", "to": "...", "why": "..."}}]}}, or {{"corrections": []}} when nothing needs correcting. For instance, {json_example}

Page:
<<<
{text}
>>>"""

WORD = re.compile(f"(?:{LETTER.pattern})+")
# Everyday words that look like a misread term but stand correctly after a particle, and the particles.
FUNCTION_WORDS = tuple(MESSAGES["function_words"])
AFTER_PARTICLE = re.compile(f"(?:{'|'.join(MESSAGES['particles'])})\\s*$")
MARK_LABEL = re.compile(r"^\W|\W+$")
HANGUL_WORD = re.compile(f"(?:{HANGUL.pattern}){{2,}}")


CORRECTION_RULES = "rules-3"


def load_terms(path: Path) -> tuple[list[str], str]:
    """The term list and a sha256 of its file and the rules, which tells a page it was corrected with this very list."""
    raw = path.read_bytes()
    terms = [line.strip() for line in raw.decode("utf-8").splitlines()
             if line.strip() and not line.startswith("#") and len(line.strip()) >= 2]
    return terms, hashlib.sha256(raw + CORRECTION_RULES.encode()).hexdigest()


def parse_corrections(answer: str) -> list[dict]:
    start = answer.find("{")
    if start < 0:
        return []
    try:
        data, _ = json.JSONDecoder().raw_decode(answer[start:])
    except json.JSONDecodeError:
        return []
    items = data.get("corrections") if isinstance(data, dict) else None
    return [item for item in items if isinstance(item, dict)] if isinstance(items, list) else []


def changed_span(old: str, new: str) -> tuple[str, str]:
    """What stands between the parts two phrases share at both ends."""
    head = 0
    while head < min(len(old), len(new)) and old[head] == new[head]:
        head += 1
    tail = 0
    while tail < min(len(old), len(new)) - head and old[-1 - tail] == new[-1 - tail]:
        tail += 1
    return old[head:len(old) - tail], new[head:len(new) - tail]


def refusal_of(item: dict, text: str, doc_text: str, terms: list[str]) -> str | None:
    """Why a proposed correction is not applied, or None where it passes every condition."""
    old, new = item.get("from"), item.get("to")
    if not isinstance(old, str) or not isinstance(new, str) or not old or not new:
        return "the proposal names no phrase to change or to change it to"
    if old not in text:
        return "the phrase is not on the page as written"
    if old == new:
        return "the phrase is not changed"
    guarded = list(MARKERS.values()) + [CORRECTION_OPEN[0], CORRECTION_CLOSE, "[", "]"]
    if any(mark in old or mark in new for mark in guarded):
        return "the phrase touches a mark"
    removed, added = changed_span(old, new)
    if max(len(removed), len(added)) > CHANGED_SYLLABLES:
        return f"the change is more than {CHANGED_SYLLABLES} syllables"
    replaced = [word for word in WORD.findall(old) if word not in WORD.findall(new)]
    for word in [removed] + replaced:
        if word in terms:
            return f"{word}, which it replaces, is a listed term itself"
    if re.search(r"[0-9A-Za-z]", removed + added) or re.findall(r"\d+", old) != re.findall(r"\d+", new):
        return "the change touches a digit or a Latin letter"
    fresh = [word for word in WORD.findall(new) if word not in WORD.findall(old)]
    if not fresh:
        return "no word is changed"
    for word in (word for word in WORD.findall(old) if word in FUNCTION_WORDS and word not in WORD.findall(new)):
        for hit in re.finditer(re.escape(old), text):
            before = text[:hit.start()] + old[:old.index(word)]
            if AFTER_PARTICLE.search(before):
                return f"{word} stands after a particle on the page, as the everyday word it is"
    elsewhere = doc_text.replace(old, "\0")
    for word in fresh:
        if not any(term in word for term in terms) and word not in elsewhere:
            return f"the new word {word} is neither a listed term nor written elsewhere in the document"
    return None


def apply_corrections(text: str, accepted: list[dict]) -> str:
    """The text with each accepted phrase replaced and followed by what was read there."""
    if not accepted:
        return text
    table = {item["from"]: item for item in accepted}
    pattern = re.compile("|".join(re.escape(old) for old in sorted(table, key=len, reverse=True)))
    return pattern.sub(lambda hit: table[hit.group(0)]["to"] + CORRECTION_OPEN + hit.group(0) + CORRECTION_CLOSE,
                       text)


def undo_corrections(text: str, corrections: list[dict]) -> str:
    for item in corrections:
        text = text.replace(item["to"] + CORRECTION_OPEN + item["from"] + CORRECTION_CLOSE, item["from"])
    return text


def other_words(texts: list[str], own: int, terms: list[str]) -> list[str]:
    """The Hangul words that stand two or more times on the pages of a document other than this one."""
    counts: collections.Counter = collections.Counter()
    for index, text in enumerate(texts):
        if index != own:
            counts.update(HANGUL_WORD.findall(text))
    return [word for word, seen in counts.most_common(OTHER_WORDS * 2)
            if seen >= 2 and word not in terms][:OTHER_WORDS]


def correct_page(pool: BackendPool, record: dict, page: dict, texts: list[str], own: int, terms: list[str],
                 options: argparse.Namespace) -> dict:
    """One engine page's list of corrections asked, judged phrase by phrase, and kept beside its text."""
    prompt = CORRECT_PROMPT.format(name=record.get("name") or "",
                                   category=Path(record.get("rel_path") or "").parent.name,
                                   terms=", ".join(terms), words=", ".join(other_words(texts, own, terms)),
                                   text=page["text"], mark=MARKERS["handwriting"],
                                   kept=MESSAGES["correction.kept_example"],
                                   misread_example=MESSAGES["correction.misread_example"],
                                   function_examples=MESSAGES["correction.function_examples"],
                                   json_example=MESSAGES["correction.json_example"])
    answer = ask_engine(pool, [], prompt, CORRECT_TOKENS, options.timeout)
    doc_text = "\n".join(texts)
    accepted: list[dict] = []
    refused: list[dict] = []
    for item in parse_corrections(answer["text"]):
        entry = {"from": item.get("from"), "to": item.get("to"), "why": item.get("why")}
        reason = refusal_of(item, page["text"], doc_text, terms)
        if reason is None and any(entry["from"] == kept["from"] for kept in accepted):
            reason = "the phrase is already corrected another way"
        if reason:
            refused.append(dict(entry, reason=reason))
        else:
            accepted.append(entry)
    corrected = apply_corrections(page["text"], accepted)
    if undo_corrections(corrected, accepted) != page["text"]:
        refused += [dict(entry, reason="the correction does not undo to the page as the engine read it")
                    for entry in accepted]
        accepted, corrected = [], page["text"]
    return {"corrected": corrected, "corrections": accepted, "refused": refused,
            "correct_backend": answer["backend"], "correct_tokens": answer["output_tokens"]}


def correct_document(record: dict, pool: BackendPool, terms: list[str], terms_sha: str,
                     options: argparse.Namespace) -> dict:
    """Every engine page of a document corrected against the term list; a page already done with it is kept."""
    counts = {"asked": 0, "applied": 0, "refused": 0, "failed": 0}
    pages = record.get("pages") or []
    texts = [page.get("text") or "" for page in pages]
    for index, page in enumerate(pages):
        if page.get("method") != "engine" or page.get("error") or not page.get("text"):
            continue
        if page.get("corrected_with") == terms_sha:
            continue
        counts["asked"] += 1
        try:
            page.update(correct_page(pool, record, page, texts, index, terms, options))
        except ReadError as exc:
            page["correct_error"] = str(exc)[:200]
            counts["failed"] += 1
            continue
        page["corrected_with"] = terms_sha
        page.pop("correct_error", None)
        counts["applied"] += len(page["corrections"])
        counts["refused"] += len(page["refused"])
    return counts


# ------------------------------------------------------------ the Markdown beside a document

HEADER_GENERATOR = "generator: bmo-eye transcribe"
HEADER_OPEN = "---\n" + HEADER_GENERATOR + "\n"

def code_commit() -> str:
    """The commit of the code that wrote a file, so a reading can be traced to the script that made it."""
    here = Path(__file__).resolve().parent
    out, _ = run_tool(["git", "-C", str(here), "rev-parse", "--short=9", "HEAD"], timeout=20)
    return (out or "unknown").strip()


def own_markdown(head: str) -> bool:
    """Whether the start of a file is the header this route writes, so the file is its own to rewrite."""
    return head.replace("\r\n", "\n").startswith(HEADER_OPEN)


def markdown_names(rows: list[dict]) -> dict[str, Path]:
    """Each document's Markdown path beside it; where two documents share a stem in a folder, the full name."""
    stems: collections.Counter = collections.Counter()
    for row in rows:
        path = Path(row["source_path"])
        stems[(str(path.parent), path.stem.lower())] += 1
    names: dict[str, Path] = {}
    for row in rows:
        path = Path(row["source_path"])
        crowded = stems[(str(path.parent), path.stem.lower())] > 1
        names[row["source_path"]] = path.with_name((path.name if crowded else path.stem) + ".md")
    return names


def reason_of_error(row: dict, record: dict | None) -> str:
    kind = row.get("error_kind") or (record or {}).get("error_kind")
    said = MESSAGES.get(f"kind.{kind}")
    detail = row.get("error") or (record or {}).get("error")
    if kind == "unsupported-format":
        return say("reason.suffix", said=said, suffix=row.get("suffix") or say("reason.no_suffix"))
    if said and kind in ("convert-failed", "broken") and detail:
        return say("reason.detail", said=said, detail=detail)
    return said or (say("reason.unread_detail", detail=detail) if detail else say("reason.unread"))


def reason_of_page(page: dict) -> str:
    error = page.get("error") or ""
    if error.startswith("the engine wrote past the page"):
        return say("page.wrote_past")
    if error.startswith("the page was never read"):
        return say("page.never_read")
    if error.startswith("the engine answered no words"):
        return say("page.no_words")
    return error or say("reason.unread")


def read_ways(page: dict) -> list[dict]:
    """The ways a page was read, not counting the short tries that only settled which way up it stands."""
    return [entry for entry in page.get("ways") or [] if entry["way"] != "short"]


def ways_line(page: dict) -> str:
    said = []
    for entry in read_ways(page):
        label = say(f"way.{entry['way']}")
        if entry.get("kind") == "hosted":
            label = say("way.hosted", label=label)
        verdict = say(f"verdict.{entry['verdict']}")
        if entry["verdict"] == "no answer" and entry.get("reason"):
            verdict += f" ({str(entry['reason'])[:160]})"
        said.append(say("way.entry", label=label, angle=entry["angle"], verdict=verdict))
    return ", ".join(said)


def page_body(page: dict, converted: bool) -> str:
    """One page's heading, how it was read, and its words."""
    lines = [say("page.heading", n=page["n"]), ""]
    if page.get("error") and not page.get("text"):
        lines.append(say("page.unreadable", reason=reason_of_page(page)))
        if page.get("ways"):
            lines.append(say("page.tried", ways=ways_line(page)))
        if page.get("unread_with"):
            lines.append(say("page.retry"))
        return "\n".join(lines)
    if page.get("method") == "pdftotext":
        how = say("how.converted" if converted else "how.text")
        if page.get("marks_error"):
            how += say("how.marks_error", error=page["marks_error"])
    else:
        rotation = page.get("rotation") or {}
        how = say("how.engine", backend=page.get("backend") or "-", dpi=page.get("dpi") or "-",
                  parts=page.get("parts") or 1)
        if rotation.get("angle"):
            how += say("how.turned", angle=rotation["angle"])
        if len(read_ways(page)) > 1:
            how += say("how.retried", ways=ways_line(page))
        if page.get("truncated"):
            how += say("how.cut")
    lines += [say("page.how", how=how), "", page.get("corrected") or page.get("text") or ""]
    if page.get("marks"):
        lines += ["", say("page.marks"), ""] + [f"- {mark}" for mark in page["marks"]]
    return "\n".join(lines)


def compose_markdown(row: dict, record: dict | None, base: dict | None, run: str, commit: str) -> str:
    """The Markdown a document gets: its header, the reading note, and its pages."""
    source = base or record
    pages = (source or {}).get("pages") or []
    converted = bool((source or {}).get("converted"))
    expected = row.get("pages") or 0
    head = ["---", HEADER_GENERATOR, f"source: {json.dumps(row.get('name') or '', ensure_ascii=False)}",
            f"sha256: {row.get('sha256') or ''}", f"pages: {expected}", f"run: {json.dumps(run, ensure_ascii=False)}",
            f"commit: {commit}", f"read_at: {(record or {}).get('read_at') or ''}", "---", ""]
    body = [f"# {row.get('name')}", "", say("note.title"), ""]

    if record is None:
        body += [say("note.unread"), ""]
        return "\n".join(head + body) + "\n"
    if row.get("status") == "error" or row.get("route") in ("unsupported", "error"):
        body += [say("note.error", reason=reason_of_error(row, record)), ""]
        return "\n".join(head + body) + "\n"
    if not row.get("page"):
        body += [say("note.no_pages"), ""]
        return "\n".join(head + body) + "\n"

    by_text = [page for page in pages if page.get("method") == "pdftotext" and not page.get("error")]
    by_engine = [page for page in pages if page.get("method") == "engine" and not page.get("error")]
    failed = [page for page in pages if page.get("error") and not page.get("text")]
    methods = []
    if by_text:
        methods.append(say("note.by_converted_text" if converted else "note.by_text", n=len(by_text)))
    if by_engine:
        methods.append(say("note.by_engine", n=len(by_engine)))
    if failed:
        methods.append(say("note.by_failed", n=len(failed)))
    body.append(say("note.methods", methods=", ".join(methods) or say("note.none"), pages=expected))
    if converted:
        body.append(say("note.converted", suffix=row.get("suffix")))
    if by_engine:
        nodes = sorted({node for page in by_engine for node in (page.get("backend") or "").split("+") if node})
        models = sorted({model for page in by_engine for model in (page.get("model") or "").split("+") if model})
        body.append(say("note.engine", nodes=", ".join(nodes), models=", ".join(models), dpi=by_engine[0].get("dpi")))
        turned = [page for page in by_engine if (page.get("rotation") or {}).get("angle")]
        if turned:
            body.append(say("note.turned", pages=", ".join(
                say("note.turned_item", n=page["n"], angle=page["rotation"]["angle"], how=page["rotation"].get("how"))
                for page in turned)))
        retried = [page for page in by_engine if len(read_ways(page)) > 1]
        if retried:
            body.append(say("note.retried", pages=", ".join(
                say("note.retried_item", n=page["n"], ways=ways_line(page)) for page in retried)))
    marked = [page for page in by_text if page.get("backend")]
    if marked:
        body.append(say("note.marked", n=len(marked)))
    applied = sum(len(page.get("corrections") or []) for page in pages)
    refused = sum(len(page.get("refused") or []) for page in pages)
    if any(page.get("corrected_with") for page in pages):
        body.append(say("note.corrected", applied=applied, refused=refused,
                        open=CORRECTION_OPEN, close=CORRECTION_CLOSE))
    else:
        body.append(say("note.not_corrected"))
    counts = {name: sum((page.get("markers") or {}).get(name, 0) for page in pages) for name in MARKERS}
    if any(counts.values()):
        body.append(say("note.markers", list=", ".join(
            f"{MARK_LABEL.sub('', MARKERS[name])} {count}" for name, count in counts.items() if count)))
    else:
        body.append(say("note.no_markers"))
    for page in failed:
        body.append(say("note.failed_page", n=page["n"], reason=reason_of_page(page))
                    + (say("note.failed_tried", ways=ways_line(page)) if page.get("ways") else ""))
    if (record or {}).get("shared_from"):
        body.append(say("note.shared", path=record["shared_from"].get("rel_path")))
    body.append("")
    for page in sorted(pages, key=lambda item: item["n"]):
        body += [page_body(page, converted), ""]
    return "\n".join(head + body).rstrip("\n") + "\n"


def write_markdown(target: Path, text: str) -> str:
    """The file written beside its document: new, rewritten, unchanged, or kept because it is not this route's."""
    if target.exists():
        try:
            with open(target, "rb") as handle:
                head = handle.read(200).decode("utf-8", "replace")
                handle.seek(0)
                existing = handle.read()
        except OSError as exc:
            return f"error: {type(exc).__name__}"
        if not own_markdown(head):
            return "kept"
        if existing == text.encode("utf-8"):
            return "unchanged"
        outcome = "rewritten"
    else:
        outcome = "written"
    tmp = target.with_name(f".{target.name}.tmp-{os.getpid()}-{threading.get_ident()}")
    tmp.write_text(text, encoding="utf-8")
    os.replace(tmp, target)
    return outcome


def load_record(pages_dir: Path, doc_id: str) -> dict | None:
    path = pages_dir / f"{doc_id}.json"
    if not path.is_file():
        return None
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except (json.JSONDecodeError, OSError):
        return None


def write_document(row: dict, pages_dir: Path, target: Path, run: str, commit: str) -> tuple[str, str]:
    """One document's Markdown composed from its record (or its original's) and written; its outcome."""
    record = load_record(pages_dir, row["doc_id"])
    base = None
    if record and record.get("shared_from"):
        base = load_record(pages_dir, record["shared_from"]["doc_id"])
    if record is not None and record.get("status") == "reading":
        record = None
    text = compose_markdown(row, record, base, run, commit)
    return write_markdown(target, text), text


# ------------------------------------------------ the owner's PC, through the jake hub's control API

TRANSFER_CHUNK = 1 << 20   # the bytes of an upload sent in one piece of the request body
FETCH_SUFFIXES = IMAGE_SUFFIXES | OFFICE_SUFFIXES | {".pdf"}


class HubError(Exception):
    """The hub refused, or the machine behind it did not do what was asked."""


class Hub:
    """The hub's control API, reached the way the unit's own speech path reaches it: its address and token from the settings."""

    def __init__(self, settings_path: str, agent: str):
        raw = tomllib.loads(Path(os.path.expanduser(settings_path)).read_text(encoding="utf-8"))
        speech = raw.get("speech") or {}
        self.url = str(speech.get("hub") or "http://127.0.0.1:8791").rstrip("/")
        env_file = Path(os.path.expanduser(str(speech.get("hub_env") or "~/.local/share/jake/hub.env")))
        token = ""
        for line in env_file.read_text(encoding="utf-8").splitlines():
            if line.startswith("JAKE_CONTROL_TOKEN="):
                token = line.split("=", 1)[1].strip()
        if not token:
            raise HubError(f"{env_file}: no JAKE_CONTROL_TOKEN")
        self._token = token
        self.agent = agent

    def events(self, route: str, query: dict, body: bytes | None = None, content_type: str = "application/json",
               timeout: int = 600):
        """The server-sent events a control call answers with, as (event, data) pairs."""
        address = f"{self.url}{route}?" + urllib.parse.urlencode(dict(query, agent=self.agent))
        request = urllib.request.Request(address, data=body if body is not None else b"{}", method="POST",
                                         headers={"authorization": f"Bearer {self._token}",
                                                  "content-type": content_type})
        try:
            response = urllib.request.urlopen(request, timeout=timeout)
        except urllib.error.HTTPError as exc:
            detail = exc.read().decode("utf-8", "replace")[:200] if exc.fp else str(exc)
            raise HubError(f"the hub answered {exc.code}: {detail}") from exc
        except (urllib.error.URLError, TimeoutError, OSError) as exc:
            raise HubError(f"the hub: {type(exc).__name__}: {exc}") from exc
        with response:
            name, data = None, []
            for raw in response:
                line = raw.decode("utf-8", "replace").rstrip("\r\n")
                if not line:
                    if name is not None:
                        try:
                            yield name, json.loads("\n".join(data) or "null")
                        except json.JSONDecodeError:
                            yield name, None
                    name, data = None, []
                elif line.startswith("event:"):
                    name = line[6:].strip()
                elif line.startswith("data:"):
                    data.append(line[5:].lstrip())

    def exec(self, command: str, shell: str = "powershell") -> bytes:
        """A command run on the machine, its standard output returned; any other outcome is an error."""
        out = bytearray()
        code = None
        for name, data in self.events("/exec", {}, json.dumps({"shell": shell, "command": command}).encode("utf-8")):
            if name == "stdout":
                out += base64.b64decode(data["chunk"]["base64"])
            elif name == "stderr":
                continue
            elif name == "exit":
                code = data.get("code")
            elif name in ("ended", "error"):
                raise HubError(f"the command did not run: {(data or {}).get('reason') or (data or {}).get('message')}")
        if code != 0:
            raise HubError(f"the command exited with {code}")
        return bytes(out)

    def exec_json(self, command: str):
        """A command that answers its JSON as base64 of UTF-8 text, so no code page changes a word of it."""
        raw = self.exec(command).strip()
        return json.loads(base64.b64decode(raw).decode("utf-8-sig"))

    def download(self, remote: str, target: Path) -> tuple[str, int]:
        """One file carried here; accepted only when the bytes arrived hash to the checksum the transfer declares."""
        target.parent.mkdir(parents=True, exist_ok=True)
        tmp = target.with_name(f".{target.name}.part-{threading.get_ident()}")
        digest = hashlib.sha256()
        size = 0
        declared = None
        try:
            with open(tmp, "wb") as handle:
                for name, data in self.events("/download", {"path": remote}):
                    if name == "chunk":
                        piece = base64.b64decode(data["chunk"]["base64"])
                        handle.write(piece)
                        digest.update(piece)
                        size += len(piece)
                    elif name == "completed":
                        declared = data
                    elif name in ("error", "ended"):
                        raise HubError(f"the download failed: {(data or {}).get('message') or (data or {}).get('reason')}")
            if declared is None:
                raise HubError("the download never completed")
            if digest.hexdigest() != declared.get("checksum") or size != declared.get("total"):
                raise HubError("the bytes that arrived do not match the checksum the transfer declared")
            os.replace(tmp, target)
            return digest.hexdigest(), size
        finally:
            tmp.unlink(missing_ok=True)

    def upload(self, remote: str, data: bytes) -> None:
        """One file put on the machine; done only when the hub says the write was verified."""
        digest = hashlib.sha256(data).hexdigest()
        done = False
        for name, answer in self.events("/upload", {"path": remote, "total": len(data), "checksum": digest},
                                        data, "application/octet-stream"):
            if name == "completed":
                done = (answer or {}).get("checksum") == digest
            elif name in ("error", "ended"):
                raise HubError(f"the upload failed: {(answer or {}).get('message') or (answer or {}).get('reason')}")
        if not done:
            raise HubError("the upload was not confirmed")


def ps_quote(value: str) -> str:
    """A PowerShell single-quoted string."""
    return "'" + value.replace("'", "''") + "'"


def ps_json(script: str) -> str:
    """A script whose last value is answered as base64 of its JSON in UTF-8."""
    return ("$ErrorActionPreference = 'Stop'\n" + script + "\n"
            "[Console]::Out.Write([Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($answer)))\n")


def list_remote(hub: Hub, remote: str) -> list[dict]:
    """Every file under the folder on the PC: its path under it, its size and its modification time in UTC."""
    script = ps_json(
        f"$root = (Get-Item -LiteralPath {ps_quote(remote)}).FullName.TrimEnd([char]92, [char]47)\n"
        "$items = @(Get-ChildItem -LiteralPath $root -Recurse -File -Force | ForEach-Object {\n"
        "  [pscustomobject]@{ rel = ($_.FullName.Substring($root.Length).TrimStart([char]92, [char]47) -replace '\\\\', '/');\n"
        "                    size = $_.Length; mtime = $_.LastWriteTimeUtc.ToString('o') } })\n"
        "$answer = ConvertTo-Json -InputObject $items -Compress")
    return hub.exec_json(script) or []


def remote_join(remote: str, rel: str) -> str:
    separator = "\\" if "\\" in remote else "/"
    return remote.rstrip("\\/") + separator + rel.replace("/", separator)


def safe_rel(rel: str) -> Path | None:
    parts = [part for part in rel.split("/") if part]
    if not parts or any(part in (".", "..") for part in parts):
        return None
    return Path(*parts)


def fetch_wanted(rel: str) -> bool:
    name = rel.rsplit("/", 1)[-1]
    return (not name.startswith((".", "~$"))
            and Path(name).suffix.lower() in FETCH_SUFFIXES and Path(name).suffix.lower() not in SIDECAR_SUFFIXES)


def cmd_fetch(args: argparse.Namespace) -> int:
    out = run_folder(args)
    out.mkdir(parents=True, exist_ok=True)
    try:
        hub = Hub(args.settings, args.agent)
        listing = list_remote(hub, args.remote)
    except (HubError, OSError, tomllib.TOMLDecodeError) as exc:
        print(f"fetch: {exc}", file=sys.stderr)
        return 1
    mirror = out / "mirror"
    state_path = out / "fetched.json"
    state = json.loads(state_path.read_text(encoding="utf-8")) if state_path.is_file() else {}
    with open(out / "remote.jsonl", "w", encoding="utf-8") as handle:
        for item in listing:
            handle.write(json.dumps(item, ensure_ascii=False) + "\n")
    wanted = [item for item in listing if fetch_wanted(item["rel"])]
    if args.only:
        wanted = [item for item in wanted if args.only.lower() in item["rel"].lower()]
    if args.limit:
        wanted = wanted[:args.limit]
    suffixes = tally([{"suffix": Path(item["rel"]).suffix.lower() or "(none)"} for item in listing], "suffix")
    no_way = {suffix: count for suffix, count in suffixes.items()
              if suffix != ".md" and not readable_suffix(suffix)}
    todo = []
    for item in wanted:
        known = state.get(item["rel"])
        local = safe_rel(item["rel"])
        if local is None:
            continue
        if not (known and known["size"] == item["size"] and known["mtime"] == item["mtime"]
                and (mirror / local).is_file()):
            todo.append(item)
    print(f"remote files {len(listing)}  to carry {len(wanted)}  already here {len(wanted) - len(todo)}  "
          f"carrying {len(todo)}")
    if no_way:
        print("no way to read: " + ", ".join(f"{suffix} x{count}" for suffix, count in no_way.items()))
    lock = threading.Lock()
    failed: list[dict] = []
    carried = 0

    def carry(item: dict) -> None:
        nonlocal carried
        local = mirror / safe_rel(item["rel"])
        try:
            digest, size = hub.download(remote_join(args.remote, item["rel"]), local)
        except (HubError, OSError) as exc:
            with lock:
                failed.append({"rel": item["rel"], "reason": str(exc)[:200]})
            return
        stamp = datetime.datetime.fromisoformat(item["mtime"].replace("Z", "+00:00")).timestamp()
        os.utime(local, (stamp, stamp))
        with lock:
            state[item["rel"]] = {"size": item["size"], "mtime": item["mtime"], "sha256": digest}
            carried += 1
            write_json(state_path, state)

    with concurrent.futures.ThreadPoolExecutor(max_workers=max(1, args.fetch_jobs)) as threads:
        list(threads.map(carry, todo))
    summary = {"at": now(), "agent": args.agent, "remote": args.remote, "remote_files": len(listing),
               "wanted": len(wanted), "carried": carried, "failed": failed, "no_way_to_read": no_way,
               "by_extension": suffixes}
    write_json(out / "fetch-summary.json", summary)
    print(f"carried {carried}, failed {len(failed)}")
    for item in failed[:10]:
        print(f"  failed: {item['rel']}: {item['reason']}")
    return 0 if not failed else 1


def check_remote(hub: Hub, remote: str, rels: list[str]) -> dict[str, dict]:
    """For each path under the PC's folder: whether a file stands there, how it starts, and its sha256."""
    wanted = base64.b64encode(json.dumps(rels, ensure_ascii=False).encode("utf-8")).decode("ascii")
    script = ps_json(
        f"$root = (Get-Item -LiteralPath {ps_quote(remote)}).FullName.TrimEnd([char]92, [char]47)\n"
        f"$rels = @([Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('{wanted}')) | ConvertFrom-Json)\n"
        "$sha = [Security.Cryptography.SHA256]::Create()\n"
        "$found = @(foreach ($rel in $rels) {\n"
        "  $path = Join-Path $root ($rel -replace '/', [IO.Path]::DirectorySeparatorChar)\n"
        "  if (Test-Path -LiteralPath $path -PathType Leaf) {\n"
        "    $bytes = [IO.File]::ReadAllBytes($path)\n"
        "    [pscustomobject]@{ rel = $rel; exists = $true;\n"
        "      head = [Text.Encoding]::UTF8.GetString($bytes, 0, [Math]::Min(200, $bytes.Length));\n"
        "      sha256 = ([BitConverter]::ToString($sha.ComputeHash($bytes)) -replace '-', '').ToLower() }\n"
        "  } else { [pscustomobject]@{ rel = $rel; exists = $false; head = ''; sha256 = '' } }\n"
        "})\n"
        "$answer = ConvertTo-Json -InputObject $found -Compress")
    return {item["rel"]: item for item in hub.exec_json(script) or []}


def place_files(hub: Hub, remote: str, files: list[tuple[str, Path]]) -> dict:
    """Markdown files put beside their originals on the PC; a file there that is not this route's is left and named."""
    result = {"placed": [], "unchanged": [], "refused": [], "failed": []}
    for start in range(0, len(files), 40):
        batch = files[start:start + 40]
        try:
            found = check_remote(hub, remote, [rel for rel, _ in batch])
        except HubError as exc:
            result["failed"] += [{"rel": rel, "reason": str(exc)[:200]} for rel, _ in batch]
            continue
        for rel, local in batch:
            there = found.get(rel) or {}
            data = local.read_bytes()
            if there.get("exists"):
                if not own_markdown(there.get("head") or ""):
                    result["refused"].append({"rel": rel, "reason": "a file of someone else stands there"})
                    continue
                if there.get("sha256") == hashlib.sha256(data).hexdigest():
                    result["unchanged"].append(rel)
                    continue
            try:
                hub.upload(remote_join(remote, rel), data)
                result["placed"].append(rel)
            except HubError as exc:
                result["failed"].append({"rel": rel, "reason": str(exc)[:200]})
    return result


def merge_place(total: dict, part: dict) -> None:
    for key in total:
        total[key] += part[key]


def cmd_place(args: argparse.Namespace) -> int:
    out = run_folder(args)
    summary_path = out / "write-summary.json"
    if not summary_path.is_file():
        print(f"no write summary at {summary_path}; run write first", file=sys.stderr)
        return 2
    written = json.loads(summary_path.read_text(encoding="utf-8")).get("files") or []
    files = [(item["md_rel"], Path(item["md"])) for item in written if item.get("own")]
    try:
        hub = Hub(args.settings, args.agent)
    except (HubError, OSError, tomllib.TOMLDecodeError) as exc:
        print(f"place: {exc}", file=sys.stderr)
        return 1
    total = {"placed": [], "unchanged": [], "refused": [], "failed": []}
    merge_place(total, place_files(hub, args.remote, files))
    write_json(out / "place-summary.json", dict(total, at=now(), agent=args.agent, remote=args.remote))
    print(f"placed {len(total['placed'])}, unchanged {len(total['unchanged'])}, "
          f"left alone {len(total['refused'])}, failed {len(total['failed'])}")
    return 0 if not total["failed"] else 1


# ---------------------------------------------------------------- the commands that read, correct and write

def run_folder(args: argparse.Namespace) -> Path:
    return Path(os.path.expanduser(args.out)) if args.out else RUNS_ROOT / args.run


def open_engines(args: argparse.Namespace, needed: bool) -> tuple[BackendPool | None, dict, list[str]]:
    """The engines the run was given, each checked by a picture it must read, and the pool that asks them."""
    backends, notes = load_backends(args.settings, args.allow_hosted,
                                    [name.strip() for name in args.node.split(",") if name.strip()])
    checked: dict[str, dict] = {}
    if backends and needed:
        backends, checked = check_engines(backends, args.timeout)
        for name, info in checked.items():
            if info["probe"] == "ok":
                print(f"  probe {name}: ok — reads as {info['model']}"
                      + (f", {info['engine']}" if info["engine"] else "")
                      + f", {info['seconds']}s")
            else:
                print(f"  probe {name}: set aside — {info['probe']}")
    return (BackendPool(backends) if (backends or checked) else None), checked, notes


def engine_key(checked: dict, hosted: bool) -> str | None:
    """Which engines a page was asked of: the nodes that answered the probe with the model file each serves."""
    served = sorted(f"{name}={info.get('model_file') or info.get('model')}" for name, info in checked.items()
                    if info.get("probe") == "ok")
    return hashlib.sha256(json.dumps([served, hosted]).encode()).hexdigest()[:16] if served else None


def pick_rows(args: argparse.Namespace, manifest: Path) -> list[dict]:
    rows = list(load_manifest(manifest).values())
    if args.only:
        needle = args.only.lower()
        rows = [row for row in rows if needle in str(row.get("rel_path", "")).lower()]
    if args.include:
        rows = [row for row in rows if fnmatch.fnmatch(row.get("rel_path", ""), args.include)]
    rows.sort(key=lambda row: row.get("rel_path") or "")
    return rows[:args.limit] if args.limit else rows


def read_documents(args: argparse.Namespace, after=None) -> int:
    """Read the documents of a run's manifest; `after(record, row, pool)` is called as each one is finished."""
    out = run_folder(args)
    manifest = out / "manifest.jsonl"
    if not manifest.is_file():
        print(f"no manifest at {manifest}; run scan first", file=sys.stderr)
        return 2
    args.pages = str(out / "pages")
    rows = pick_rows(args, manifest)

    # A byte-identical copy is read once: the first row of each sha256 group is read, the rest share it.
    canonical: dict[str, dict] = {}
    to_read: list[dict] = []
    copies_of: dict[str, list[dict]] = {}
    shared_count = 0
    for row in rows:
        digest = row.get("sha256")
        if digest and digest in canonical:
            copies_of.setdefault(canonical[digest]["doc_id"], []).append(row)
            shared_count += 1
        else:
            if digest:
                canonical[digest] = row
            to_read.append(row)

    engine_pages = sum(row.get("engine_pages") or 0 for row in to_read)
    text_pages = sum(row.get("text_pages") or 0 for row in to_read)
    pictured = sum(1 for row in to_read for page in row.get("page") or []
                   if page.get("text_trusted") and (page.get("images") or 0) > 0)
    print(f"documents {len(rows)}  pages {sum(row.get('pages') or 0 for row in rows)}  "
          f"as text {text_pages}  by engine {engine_pages}  text pages with a picture {pictured}"
          + (f"  shared {shared_count} copies read once with their originals" if shared_count else ""))
    backends, notes = load_backends(args.settings, args.allow_hosted,
                                    [name.strip() for name in args.node.split(",") if name.strip()])
    print(f"engines: {', '.join(b.name for b in backends) or 'none'}"
          + (f"  dpi {args.dpi}  max side {args.max_side}  tokens {args.max_tokens}" if backends else ""))
    for note in notes:
        print(f"  note: {note}")
    if args.dry_run:
        for row in rows[:20]:
            print(" ", row.get("rel_path"), row.get("route"), row.get("pages"), row.get("engine_pages"))
        return 0
    if not backends and (engine_pages or pictured):
        print("no engine answers, and pages need one: only the text layers will be read", file=sys.stderr)

    pool, checked, _ = open_engines(args, bool(engine_pages or pictured or getattr(args, "engine_needed", False)))
    args.engine_key = engine_key(checked, args.allow_hosted)
    Path(args.pages).mkdir(parents=True, exist_ok=True)
    log = open(out / "read.log", "a", encoding="utf-8")
    started = time.time()
    read: list[dict] = []
    lock = threading.Lock()
    done_count = 0

    def hold(row: dict, page: dict) -> None:
        """One line of what a page was read as. Never a word of the page itself."""
        rotation = page.get("rotation") or {}
        with lock:
            log.write(f"{now()}\t{row.get('rel_path')}\t{page.get('n')}\t{page.get('method')}\t"
                      f"{page.get('backend') or '-'}\t{rotation.get('how', '-')}\t{rotation.get('angle', '-')}\t"
                      f"{len(page.get('text') or '')}\t{page.get('calls') or 0}\t"
                      f"{page.get('seconds') or '-'}\t{page.get('error') or ''}\n")
            log.flush()

    def finished(record: dict, row: dict) -> None:
        nonlocal done_count
        with lock:
            read.append(record)
            done_count += 1
            if done_count % 10 == 0 or done_count == len(rows):
                print(f"  {done_count}/{len(rows)}  {int(time.time() - started)}s", flush=True)
        if after is not None:
            try:
                after(record, row, pool)
            except Exception as exc:  # what follows a reading must not cost the run its other documents
                print(f"  after {row.get('rel_path')}: {type(exc).__name__}: {exc}", file=sys.stderr)

    def work(row: dict) -> None:
        try:
            record = read_document(row, pool, args, hold)
        except Exception as exc:  # a document that cannot be read is a record, not a stopped run
            record = {"doc_id": row.get("doc_id"), "rel_path": row.get("rel_path"), "status": "error",
                      "error": f"{type(exc).__name__}: {exc}", "pages": [], "pages_expected": row.get("pages")}
        write_json(Path(args.pages) / f"{record['doc_id']}.json", record)
        finished(record, row)
        # The copies take their share of the reading their original did: no page is asked again.
        for copy in copies_of.get(row["doc_id"], []):
            shared = share_record(record, copy)
            write_json(Path(args.pages) / f"{shared['doc_id']}.json", shared)
            characters = sum(len(page.get("text") or "") for page in shared["pages"])
            with lock:
                log.write(f"{now()}\t{copy.get('rel_path')}\t-\tshared\t{row.get('doc_id')}\t-\t-\t"
                          f"{characters}\t0\t0\t\n")
                log.flush()
            finished(shared, copy)

    try:
        with concurrent.futures.ThreadPoolExecutor(max_workers=max(1, args.jobs)) as threads:
            list(threads.map(work, to_read))
    finally:
        log.close()

    pages = [page for record in read for page in record.get("pages") or []]
    read_records = [record for record in read if not record.get("shared_from")]
    read_pages = [page for record in read_records for page in record.get("pages") or []]
    summary = {
        "at": now(),
        "root": str(out),
        "node": os.uname().nodename,
        "commit": code_commit(),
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
        "pages_by_other_way": sum(1 for page in pages if len([e for e in page.get("ways") or []
                                                              if e["way"] != "short"]) > 1),
        "unread_pages": sum(1 for page in pages if page.get("error")),
        "engine_calls": sum(page.get("calls") or 0 for page in read_pages),
        "markers": {name: sum((page.get("markers") or {}).get(name, 0) for page in pages) for name in MARKERS},
        "characters": sum(len(page.get("text") or "") for page in pages),
        "output_tokens": sum(page.get("output_tokens") or 0 for page in pages),
        "cut_tokens": sum(page.get("cut_tokens") or 0 for page in pages),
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
          f"read another way {summary['pages_by_other_way']}, unread {summary['unread_pages']}, "
          f"{summary['engine_calls']} engine calls, "
          f"{summary['characters']} characters, {summary['output_tokens']} output tokens"
          + (f", {summary['shared_copies']} copies shared their originals' reading"
             if summary["shared_copies"] else ""))
    if summary["engine"].get("set_aside"):
        print(f"  set aside: " + ", ".join(f"{k} ({v})" for k, v in summary["engine"]["set_aside"].items()))
    print(f"wrote {args.pages}\nwrote {out / 'read-summary.json'}")
    return 0


def missing_libraries() -> bool:
    """Says which picture library this interpreter lacks, before a run spends time reaching the step that needs it."""
    try:
        import numpy  # noqa: F401
        from PIL import Image, ImageDraw  # noqa: F401
    except ImportError as exc:
        print(f"{exc.name} is missing from {sys.executable}; install the python3-pil and python3-numpy packages",
              file=sys.stderr)
        return True
    return False


def cmd_read(args: argparse.Namespace) -> int:
    if missing_libraries():
        return 1
    return read_documents(args)


def correct_run(args: argparse.Namespace, pool: BackendPool, terms: list[str], terms_sha: str) -> dict:
    """Every document record of a run corrected; the totals of what the engine was asked and what was applied."""
    out = run_folder(args)
    totals = {"documents": 0, "asked": 0, "applied": 0, "refused": 0, "failed": 0}
    files = [path for path in sorted((out / "pages").glob("*.json"))]

    def one(path: Path) -> None:
        record = load_record(path.parent, path.stem)
        if record is None or record.get("shared_from") or record.get("status") == "reading":
            return
        counts = correct_document(record, pool, terms, terms_sha, args)
        if counts["asked"]:
            write_json(path, record)
        totals["documents"] += 1
        for key in counts:
            totals[key] += counts[key]

    with concurrent.futures.ThreadPoolExecutor(max_workers=max(1, args.jobs)) as threads:
        list(threads.map(one, files))
    return totals


def cmd_correct(args: argparse.Namespace) -> int:
    out = run_folder(args)
    terms, terms_sha = load_terms(Path(args.terms))
    pool, checked, _ = open_engines(args, True)
    if pool is None:
        print("no engine answers: nothing can be corrected", file=sys.stderr)
        return 1
    started = time.time()
    totals = correct_run(args, pool, terms, terms_sha)
    summary = dict(totals, at=now(), seconds=round(time.time() - started, 1), terms=len(terms),
                   terms_sha256=terms_sha, commit=code_commit(), engines_checked=checked, engine=pool.report())
    write_json(out / "correct-summary.json", summary)
    print(f"corrected {totals['documents']} documents: asked {totals['asked']} pages, applied "
          f"{totals['applied']} corrections, refused {totals['refused']}, failed {totals['failed']}")
    return 0


def write_run(args: argparse.Namespace, rows: list[dict], out: Path) -> dict:
    """The Markdown beside every document of a manifest, and what became of each file."""
    names = markdown_names(rows)
    commit = code_commit()
    summary = {"at": now(), "commit": commit, "written": 0, "rewritten": 0, "unchanged": 0, "kept": [], "errors": [],
               "files": []}
    for row in rows:
        target = names[row["source_path"]]
        outcome, _ = write_document(row, out / "pages", target, args.run, commit)
        item = {"rel_path": row["rel_path"], "md": str(target),
                "md_rel": str(Path(row["rel_path"]).with_name(target.name).as_posix()),
                "own": outcome in ("written", "rewritten", "unchanged"), "outcome": outcome}
        summary["files"].append(item)
        if outcome in ("written", "rewritten", "unchanged"):
            summary[outcome] += 1
        elif outcome == "kept":
            summary["kept"].append({"document": row["rel_path"], "md": str(target)})
        else:
            summary["errors"].append({"document": row["rel_path"], "reason": outcome})
    return summary


def cmd_write(args: argparse.Namespace) -> int:
    out = run_folder(args)
    manifest = out / "manifest.jsonl"
    if not manifest.is_file():
        print(f"no manifest at {manifest}; run scan first", file=sys.stderr)
        return 2
    rows = pick_rows(args, manifest)
    summary = write_run(args, rows, out)
    write_json(out / "write-summary.json", summary)
    print(f"wrote {summary['written']} new, rewrote {summary['rewritten']}, left {summary['unchanged']} as they were, "
          f"kept {len(summary['kept'])} files that are not this route's")
    return 0


def cmd_run(args: argparse.Namespace) -> int:
    """Fetch, scan, read, correct, write and place, one document at a time, from where an earlier run stopped."""
    if missing_libraries():
        return 1
    out = run_folder(args)
    out.mkdir(parents=True, exist_ok=True)
    hub = None
    if args.agent:
        if not args.remote:
            print("--agent needs --remote, the folder on that machine", file=sys.stderr)
            return 2
        fetched = cmd_fetch(argparse.Namespace(out=args.out, run=args.run, settings=args.settings,
                                               agent=args.agent, remote=args.remote, only=args.only,
                                               limit=args.limit, fetch_jobs=args.fetch_jobs))
        if fetched not in (0, 1):
            return fetched
        root = str(out / "mirror")
        try:
            hub = Hub(args.settings, args.agent)
        except (HubError, OSError, tomllib.TOMLDecodeError) as exc:
            print(f"run: {exc}", file=sys.stderr)
            return 1
    elif args.root:
        root = args.root
    else:
        print("run needs --root, or --agent with --remote", file=sys.stderr)
        return 2
    scanned = cmd_scan(argparse.Namespace(root=root, out=args.out, run=args.run, jobs=args.scan_jobs,
                                          include=args.include, only=args.only, limit=args.limit,
                                          force=False, dry_run=args.dry_run))
    if scanned != 0 or args.dry_run:
        return scanned

    terms: list[str] = []
    terms_sha = ""
    if not args.no_correct:
        terms, terms_sha = load_terms(Path(args.terms))
    manifest_rows = list(load_manifest(out / "manifest.jsonl").values())
    names = markdown_names(manifest_rows)
    commit = code_commit()
    lock = threading.Lock()
    stats = {"corrected": {"documents": 0, "asked": 0, "applied": 0, "refused": 0, "failed": 0},
             "write": {"written": 0, "rewritten": 0, "unchanged": 0, "kept": [], "errors": [], "files": []},
             "place": {"placed": [], "unchanged": [], "refused": [], "failed": []}}
    pages_dir = out / "pages"

    def after(record: dict, row: dict, pool: BackendPool | None) -> None:
        if terms and pool is not None and not record.get("shared_from") and record.get("status") != "reading":
            counts = correct_document(record, pool, terms, terms_sha, args)
            if counts["asked"]:
                write_json(pages_dir / f"{record['doc_id']}.json", record)
            with lock:
                stats["corrected"]["documents"] += 1
                for key in counts:
                    stats["corrected"][key] += counts[key]
        target = names[row["source_path"]]
        outcome, _ = write_document(row, pages_dir, target, args.run, commit)
        item = {"rel_path": row["rel_path"], "md": str(target),
                "md_rel": str(Path(row["rel_path"]).with_name(target.name).as_posix()),
                "own": outcome in ("written", "rewritten", "unchanged"), "outcome": outcome}
        placed = None
        if hub is not None and item["own"]:
            placed = place_files(hub, args.remote, [(item["md_rel"], target)])
        with lock:
            stats["write"]["files"].append(item)
            if item["own"]:
                stats["write"][outcome] += 1
            elif outcome == "kept":
                stats["write"]["kept"].append({"document": row["rel_path"], "md": str(target)})
            else:
                stats["write"]["errors"].append({"document": row["rel_path"], "reason": outcome})
            if placed:
                merge_place(stats["place"], placed)

    args.engine_needed = bool(terms)
    code = read_documents(args, after)
    write_json(out / "write-summary.json", dict(stats["write"], at=now(), commit=commit))
    write_json(out / "correct-summary.json", dict(stats["corrected"], at=now(), terms=len(terms),
                                                  terms_sha256=terms_sha, commit=commit))
    if hub is not None:
        write_json(out / "place-summary.json", dict(stats["place"], at=now(), agent=args.agent, remote=args.remote))
    place = stats["place"]
    print(f"corrected {stats['corrected']['applied']} places in {stats['corrected']['asked']} pages, wrote "
          f"{stats['write']['written'] + stats['write']['rewritten']} Markdown files "
          f"({stats['write']['unchanged']} already there, {len(stats['write']['kept'])} not ours kept)"
          + (f", placed {len(place['placed'])} on the PC, {len(place['refused'])} left alone, "
             f"{len(place['failed'])} failed" if hub is not None else ""))
    return code


def add_read_options(parser: argparse.ArgumentParser) -> None:
    parser.add_argument("--jobs", type=int, default=min(8, (os.cpu_count() or 4)), help="documents at a time")
    parser.add_argument("--force", action="store_true", help="read every page again, keeping no earlier answer")
    parser.add_argument("--retry-unread", action="store_true",
                        help="ask again the pages every way failed on, though the engines are the same ones")
    parser.add_argument("--settings", default=DEFAULT_SETTINGS, help="the settings naming the engine nodes")
    parser.add_argument("--node", default="", help="only these nodes, by name, comma separated")
    parser.add_argument("--allow-hosted", action="store_true",
                        help="let the hosted backend read a page every local way failed on: its words leave this machine")
    parser.add_argument("--dpi", type=int, default=DEFAULT_DPI, help="the resolution a page is drawn at")
    parser.add_argument("--max-side", type=int, default=DEFAULT_MAX_SIDE,
                        help="the longest side of the picture a node is sent")
    parser.add_argument("--max-tokens", type=int, default=DEFAULT_MAX_TOKENS, help="the room a page's answer is given")
    parser.add_argument("--probe-tokens", type=int, default=DEFAULT_PROBE_TOKENS,
                        help="the room a page's way up is tried out in, before it is read whole")
    parser.add_argument("--timeout", type=int, default=DEFAULT_TIMEOUT, help="how long one call to a node is waited for")
    parser.add_argument("--keep-pages", action="store_true",
                        help="keep the pictures a page was drawn as, under the run folder")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    commands = parser.add_subparsers(dest="command", required=True)
    run_help = "the run folder under ~/.local/share/bmo/data/eye/transcribe"

    scan = commands.add_parser("scan", help="list a folder's documents and classify each one")
    scan.add_argument("--root", required=True, help="the folder holding the documents")
    scan.add_argument("--out", help="where the manifest goes (default the run folder below)")
    scan.add_argument("--run", default="default", help=run_help)
    scan.add_argument("--jobs", type=int, default=min(8, (os.cpu_count() or 4)), help="documents at a time")
    scan.add_argument("--include", help="only documents whose name or relative path matches this glob")
    scan.add_argument("--only", help="only documents whose path holds this text")
    scan.add_argument("--limit", type=int, help="stop after this many documents")
    scan.add_argument("--force", action="store_true", help="re-scan documents the manifest already holds")
    scan.add_argument("--dry-run", action="store_true", help="list what would be scanned and stop")
    scan.set_defaults(func=cmd_scan)

    read = commands.add_parser("read", help="read a scanned folder's documents page by page")
    read.add_argument("--out", help="the run folder holding the manifest (default the run below)")
    read.add_argument("--run", default="default", help=run_help)
    read.add_argument("--include", help="only documents whose relative path matches this glob")
    read.add_argument("--only", help="only documents whose path holds this text")
    read.add_argument("--limit", type=int, help="stop after this many documents")
    read.add_argument("--dry-run", action="store_true", help="list what would be read and write nothing")
    add_read_options(read)
    read.set_defaults(func=cmd_read)

    correct = commands.add_parser("correct", help="correct what the engine read against the terms of this kind of document")
    correct.add_argument("--out", help="the run folder holding the page records")
    correct.add_argument("--run", default="default", help=run_help)
    correct.add_argument("--terms", default=str(TERMS_FILE), help="the file of terms, one per line")
    correct.add_argument("--jobs", type=int, default=min(8, (os.cpu_count() or 4)), help="documents at a time")
    correct.add_argument("--settings", default=DEFAULT_SETTINGS, help="the settings naming the engine nodes")
    correct.add_argument("--node", default="", help="only these nodes, by name, comma separated")
    correct.add_argument("--allow-hosted", action="store_true", help=argparse.SUPPRESS)
    correct.add_argument("--timeout", type=int, default=DEFAULT_TIMEOUT, help="how long one call to a node is waited for")
    correct.set_defaults(func=cmd_correct)

    write = commands.add_parser("write", help="write the Markdown beside each document")
    write.add_argument("--out", help="the run folder holding the manifest and the page records")
    write.add_argument("--run", default="default", help=run_help)
    write.add_argument("--include", help="only documents whose relative path matches this glob")
    write.add_argument("--only", help="only documents whose path holds this text")
    write.add_argument("--limit", type=int, help="stop after this many documents")
    write.set_defaults(func=cmd_write)

    hub_help = {"agent": "the jake hub agent of the owner's PC", "remote": "the folder on that PC"}
    fetch = commands.add_parser("fetch", help="carry the documents of a folder on the owner's PC here, through the hub")
    fetch.add_argument("--agent", required=True, help=hub_help["agent"])
    fetch.add_argument("--remote", required=True, help=hub_help["remote"])
    fetch.add_argument("--out", help="the run folder")
    fetch.add_argument("--run", default="default", help=run_help)
    fetch.add_argument("--settings", default=DEFAULT_SETTINGS, help="the settings holding the hub's address")
    fetch.add_argument("--fetch-jobs", type=int, default=4, help="files carried at a time")
    fetch.add_argument("--only", help="only files whose path holds this text")
    fetch.add_argument("--limit", type=int, help="stop after this many files")
    fetch.set_defaults(func=cmd_fetch)

    place = commands.add_parser("place", help="put the written Markdown beside the originals on the owner's PC")
    place.add_argument("--agent", required=True, help=hub_help["agent"])
    place.add_argument("--remote", required=True, help=hub_help["remote"])
    place.add_argument("--out", help="the run folder")
    place.add_argument("--run", default="default", help=run_help)
    place.add_argument("--settings", default=DEFAULT_SETTINGS, help="the settings holding the hub's address")
    place.set_defaults(func=cmd_place)

    run = commands.add_parser("run", help="fetch, scan, read, correct, write and place, from where an earlier run stopped")
    run.add_argument("--root", help="a folder on this machine to read in place of the PC")
    run.add_argument("--agent", help=hub_help["agent"])
    run.add_argument("--remote", help=hub_help["remote"])
    run.add_argument("--out", help="the run folder")
    run.add_argument("--run", default="default", help=run_help)
    run.add_argument("--terms", default=str(TERMS_FILE), help="the file of terms, one per line")
    run.add_argument("--no-correct", action="store_true", help="leave the engine's words uncorrected")
    run.add_argument("--fetch-jobs", type=int, default=4, help="files carried at a time")
    run.add_argument("--scan-jobs", type=int, default=min(8, (os.cpu_count() or 4)), help="documents scanned at a time")
    run.add_argument("--include", help="only documents whose name or relative path matches this glob")
    run.add_argument("--only", help="only documents whose path holds this text")
    run.add_argument("--limit", type=int, help="stop after this many documents")
    run.add_argument("--dry-run", action="store_true", help="scan and list, and ask nothing")
    add_read_options(run)
    run.set_defaults(func=cmd_run)

    args = parser.parse_args(argv)
    return args.func(args)


if __name__ == "__main__":
    sys.exit(main())
