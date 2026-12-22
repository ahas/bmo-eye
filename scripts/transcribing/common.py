"""What every step of a run uses: its folder, its records, the tools it calls and its wording."""
from __future__ import annotations

import argparse
import datetime
import hashlib
import json
import os
import subprocess
from pathlib import Path


SCRIPTS = Path(__file__).parents[1]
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


def sha256_of(path: Path) -> str:
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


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


def tally(rows: list[dict], key: str) -> dict:
    out: dict[str, int] = {}
    for row in rows:
        out[str(row.get(key))] = out.get(str(row.get(key)), 0) + 1
    return dict(sorted(out.items(), key=lambda item: (-item[1], item[0])))


def write_json(path: Path, value) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(path.suffix + ".tmp")
    tmp.write_text(json.dumps(value, ensure_ascii=False, indent=1), encoding="utf-8")
    os.replace(tmp, path)


# The settings that name the vision service, the same file the service reads (docs/engines.md).
DEFAULT_SETTINGS = "~/.local/share/bmo/data/eye/settings.toml"
# What the reading note says to its Korean reader stands in its own file, one sentence to a key.
MESSAGES = json.loads((SCRIPTS / "transcribe-ko.json").read_text(encoding="utf-8"))


def say(key: str, **fields) -> str:
    return MESSAGES[key].format(**fields)


def code_commit() -> str:
    """The commit of the code that wrote a file, so a reading can be traced to the script that made it."""
    here = Path(__file__).resolve().parent
    out, _ = run_tool(["git", "-C", str(here), "rev-parse", "--short=9", "HEAD"], timeout=20)
    return (out or "unknown").strip()


def run_folder(args: argparse.Namespace) -> Path:
    return Path(os.path.expanduser(args.out)) if args.out else RUNS_ROOT / args.run
