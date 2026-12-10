#!/usr/bin/env python3
"""List and classify the documents a transcription run reads, and write the manifest and its summary.

The `scan` command walks a folder and asks each document what it is -- page count, whether each page
carries a text layer, its declared rotation, its geometry and the pictures inside it -- so the run
knows which pages it can take as text and which it must read as pictures.

It records counts and shapes only. No text a document holds is written to its manifest, its summary or
its log, so a scan leaves nothing of what the documents say in the files it makes.
"""
from __future__ import annotations

import argparse
import concurrent.futures
import datetime
import fnmatch
import hashlib
import json
import os
import re
import subprocess
import sys
import threading
import time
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

    args = parser.parse_args(argv)
    return args.func(args)


if __name__ == "__main__":
    sys.exit(main())
