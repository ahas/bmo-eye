"""The Markdown written beside each document."""
from __future__ import annotations

import collections
import json
import os
import threading
from pathlib import Path

from transcribing.common import MESSAGES, say
from transcribing.reading import MARKERS
from transcribing.correction import CORRECTION_CLOSE, CORRECTION_OPEN, MARK_LABEL


# ------------------------------------------------------------ the Markdown beside a document

HEADER_GENERATOR = "generator: bmo-eye transcribe"
HEADER_OPEN = "---\n" + HEADER_GENERATOR + "\n"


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
