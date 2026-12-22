"""A run's commands: read, correct, write, and all of them one document at a time."""
from __future__ import annotations

import argparse
import concurrent.futures
import fnmatch
import hashlib
import json
import os
import sys
import threading
import time
import tomllib
from pathlib import Path

from transcribing.common import code_commit, load_manifest, now, run_folder, tally, write_json
from transcribing.scan import cmd_scan
from transcribing.engine import BackendPool, check_engines, load_backends
from transcribing.reading import MARKERS, read_document, share_record
from transcribing.correction import correct_document, load_terms
from transcribing.markdown import load_record, markdown_names, write_document
from transcribing.hub import Hub, HubError, cmd_fetch, merge_place, place_files


def open_engines(args: argparse.Namespace, needed: bool) -> tuple[BackendPool | None, dict, list[str]]:
    """The engines the run was given, each checked by a picture it must read, and the pool that asks them."""
    backends, notes = load_backends(args.settings, args.allow_hosted)
    checked: dict[str, dict] = {}
    if backends and needed:
        backends, checked = check_engines(backends, args.timeout)
        for name, info in checked.items():
            if info["probe"] == "ok":
                print(f"  probe {name}: ok — reads as {info['model']}, {info['seconds']}s")
            else:
                print(f"  probe {name}: set aside — {info['probe']}")
    return (BackendPool(backends) if (backends or checked) else None), checked, notes


def engine_key(checked: dict, hosted: bool) -> str | None:
    """Which engine a page was asked of: the service that answered the probe with the model it serves."""
    served = sorted(f"{name}={info.get('model')}" for name, info in checked.items()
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
    backends, notes = load_backends(args.settings, args.allow_hosted)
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
        "engine": pool.report() if pool else {"calls": {}},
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
