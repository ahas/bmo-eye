"""What each document of a folder is: its pages, their text layers and the pictures in them."""
from __future__ import annotations

import argparse
import concurrent.futures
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
from pathlib import Path

from transcribing.common import RUNS_ROOT, load_manifest, now, run_tool, sha256_of, tally, write_json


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
        except FileNotFoundError:
            return ("soffice is not installed: the libreoffice-core, libreoffice-writer, libreoffice-calc "
                    "and libreoffice-impress packages bring it")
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
