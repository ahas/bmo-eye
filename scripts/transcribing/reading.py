"""A document's pages read: from the text layer, or as pictures through the engine."""
from __future__ import annotations

import argparse
import json
import os
import re
import tempfile
import time
from pathlib import Path

from transcribing.common import now, run_tool, write_json
from transcribing.scan import IMAGE
from transcribing.engine import BackendPool, ReadError, ask_engine
from transcribing.turning import (
    CLEAR_MARGIN, CLEAR_ROOM, NOT_A_PAGE, RAMBLE_TOKENS_PER_CHAR, REPETITION_SHARE, detect_rotation,
    turn_page)


DEFAULT_DPI = 300          # the band the plan measured: 200~300 dpi over a page
DEFAULT_MAX_SIDE = 2400    # a node's picture reader keeps ~300 tokens of a picture, so nothing above this is seen
DEFAULT_MAX_TOKENS = 4096  # the room a page's transcription is given, as the unit's own `read` gives it
DEFAULT_PROBE_TOKENS = 256  # the room a turn of a page is tried out in: a wrong way up rambles to its cap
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
            record["marks_error"] = "no engine is set up: the settings name no vision service"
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
                       tokens: int, way: str, kind: str = "vision") -> Reading:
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

    def attempt(angle: int, way: str, kind: str = "vision") -> tuple[int, Reading] | None:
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
        steps = [(angle, "parts2", "vision"), (angle, "whole", "vision")]
        steps += [(alternate, "whole", "vision") for alternate in alternate_angles(rotation, angle)]
        steps.append((angle, "strips4", "vision"))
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
        said = [f"{entry['way']}@{entry['angle']}" + ("/" + entry["kind"] if entry["kind"] != "vision" else "")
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
                      "error": "no engine is set up: the settings name no vision service"})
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
