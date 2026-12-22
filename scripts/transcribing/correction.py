"""The engine's misread words corrected against the terms of this kind of document."""
from __future__ import annotations

import argparse
import collections
import hashlib
import json
import re
from pathlib import Path

from transcribing.common import SCRIPTS, MESSAGES
from transcribing.engine import BackendPool, ReadError, ask_engine
from transcribing.reading import HANGUL, LETTER, MARKERS


TERMS_FILE = SCRIPTS / "riskplan-terms.txt"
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
