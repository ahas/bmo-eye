#!/usr/bin/env python3
"""Read a folder of documents page by page: their text layers as they stand, their pictures through the vision service.

The `scan` command walks a folder and asks each document what it is -- page count, whether each page
carries a text layer, its declared rotation, its geometry and the pictures inside it -- so the run
knows which pages it can take as text and which it must read as pictures.

The `read` command works through that manifest: a page with a text layer of its own is taken from the
file as it stands, and a page that is a picture is drawn at a set resolution, turned upright and
transcribed by the vision service the settings' `[vision]` section names, with its handwriting,
signatures, stamps, drawings and unreadable places marked in what it answers.

Before the first page is asked, the run checks the service once, by a probe picture of known words
and the models it serves, and shows it no page unless it reads the picture back. A byte-identical
copy of a document is read once, and its answer is shared with every copy.

The scan records counts and shapes only, so it leaves nothing of what the documents say in the files it
makes. The read writes what a page says into its own page record under the run folder, and into no log:
a run's log holds page numbers, methods, timings and counts, never a word of a document.
"""
from __future__ import annotations

import argparse
import os
import sys

from transcribing.common import DEFAULT_SETTINGS
from transcribing.scan import cmd_scan
from transcribing.engine import DEFAULT_TIMEOUT
from transcribing.reading import DEFAULT_DPI, DEFAULT_MAX_SIDE, DEFAULT_MAX_TOKENS, DEFAULT_PROBE_TOKENS
from transcribing.correction import TERMS_FILE
from transcribing.hub import cmd_fetch, cmd_place
from transcribing.run import cmd_correct, cmd_read, cmd_run, cmd_write


def add_read_options(parser: argparse.ArgumentParser) -> None:
    parser.add_argument("--jobs", type=int, default=min(8, (os.cpu_count() or 4)), help="documents at a time")
    parser.add_argument("--force", action="store_true", help="read every page again, keeping no earlier answer")
    parser.add_argument("--retry-unread", action="store_true",
                        help="ask again the pages every way failed on, though the engines are the same ones")
    parser.add_argument("--settings", default=DEFAULT_SETTINGS, help="the settings naming the vision service")
    parser.add_argument("--allow-hosted", action="store_true",
                        help="let the hosted backend read a page every vision way failed on: its words leave this machine")
    parser.add_argument("--dpi", type=int, default=DEFAULT_DPI, help="the resolution a page is drawn at")
    parser.add_argument("--max-side", type=int, default=DEFAULT_MAX_SIDE,
                        help="the longest side of the picture the vision service is sent")
    parser.add_argument("--max-tokens", type=int, default=DEFAULT_MAX_TOKENS, help="the room a page's answer is given")
    parser.add_argument("--probe-tokens", type=int, default=DEFAULT_PROBE_TOKENS,
                        help="the room a page's way up is tried out in, before it is read whole")
    parser.add_argument("--timeout", type=int, default=DEFAULT_TIMEOUT,
                        help="how long one call to the vision service is waited for, its queue included")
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
    correct.add_argument("--settings", default=DEFAULT_SETTINGS, help="the settings naming the vision service")
    correct.add_argument("--allow-hosted", action="store_true", help=argparse.SUPPRESS)
    correct.add_argument("--timeout", type=int, default=DEFAULT_TIMEOUT,
                         help="how long one call to the vision service is waited for, its queue included")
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
