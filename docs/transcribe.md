# Reading a folder of documents into Markdown

`scripts/transcribe.py` is the route that reads a folder of documents and leaves a Markdown file beside
each one. It is an operating task, not a mode: the unit's `read` answers one page at a time for an agent
over the API, while this walks a folder, works through many documents at once and writes files. Like
`scripts/measure.py` and `scripts/ocr.py`, it calls what it needs directly rather than going through the
server, so it needs no unit token and no card.

Its commands run in this order, and `run` chains them: `fetch` carries the folder off the owner's PC,
`scan` classifies each document, `read` reads its pages, `correct` mends misread terms, `write` leaves the
Markdown beside the document and `place` puts it back on the PC.

## The scan

`scan` walks a folder and answers, for every document, how its pages must be read. For a PDF it asks
poppler three things: `pdfinfo` for the page count and each page's size and declared rotation,
`pdftotext -layout` for how much text each page carries, and `pdfimages -list` for the raster lying
under each page. An image file answers with its own geometry and resolution, a multi-page TIFF with one
page per frame.

A page is taken as text only when the text is the page's own. A page under a raster that covers at least
half of it is a scanned page, and the handful of characters a scanner stamps over such a raster — a
watermark, a machine's mark — is not a text layer, so a scanned page needs real text before its text is
used at all; a page with no covering raster needs only a little. The document's route follows from its
pages: `text`, `image`, `mixed`, `blank`, `empty`, `unsupported` or `error`. The route and the page count
are what the reading step is built on, and the pages a document cannot give as text are the pages an
engine node must be shown.

### Office and Hangul documents

doc, docx, xls, xlsx, ppt, pptx, hwp, hwpx, odt, ods, odp and rtf are turned into a PDF by LibreOffice
(`SAL_DISABLESKIA=1 soffice --headless --convert-to pdf`, HWP and HWPX through the H2Orestart import
filter) and the PDF is scanned in the document's place. Each worker thread has its own LibreOffice profile
so conversions run side by side; the result is kept as `converted/<sha256>.pdf` in the run folder, so a
file is converted once. The row keeps the original's path as `source_path`, so the Markdown stands beside
the original, and the converted PDF as `converted`. A converted document's text is the document's own:
any page with a character of text is read as text, and a page that is only a picture goes to the engine.

A document that cannot be opened is a row of its own with a named reason, `error_kind`: `drm-scdsa` for a
file whose first bytes are `SCDSA`, `password` for a PDF that asks for a password or an OOXML file turned
into an encrypted container, `convert-failed` where LibreOffice made no PDF, `broken`, and
`unsupported-format` for an extension this route has no way to read. A PDF with only an owner password is
read like any other. At the start of `scan` and `fetch` the extensions without a way to read are printed
by name, and the summary holds `by_extension`.

### The scan's records

The scan also answers what the folder is made of: how many documents and pages sit under each site,
period and category folder, how the pages are oriented and what resolution they were scanned at, which
producer wrote them, and which documents are byte-for-byte the same file kept in more than one place.

A run keeps its records under `~/.local/share/bmo/data/eye/transcribe/<run>/`: `manifest.jsonl` with one
row per document, `summary.json` with the counts over the set, and `scan.log` with one line per document.
They stand there and never beside the documents. Nothing a document says is written into the manifest, the
summary or the log: they hold counts, geometry and the document's own name and place.

`scan` is resumable: a document the manifest already holds, whose size and modification time have not
changed, is kept as it stands, and each row is written as its document finishes. `--force` scans every
document again, `--jobs` sets how many are examined at once, and `--include`, `--only` and `--limit`
narrow the folder. `--dry-run` lists what would be scanned and writes nothing.

## The read

`read` works through a manifest and answers what each page says. A page the scan found to carry a text
layer of its own is taken from the file with `pdftotext -layout`, exactly as it stands: where a text layer
exists it is the page's own writing, and the engine reads the same page worse — a notice the engine
answered as "공공" for "공고" and "임주자" for "입주자" came out of `pdftotext` right. Where a picture lies
on such a page (an approval stamp set on an electronic form) the page is also drawn and the engine asked
only for what is not printed text; those lines are kept as the page's `marks`, beside the text and never
in place of it. A text page with no picture never calls the engine.

A page without a text layer is drawn as a picture with `pdftoppm` at `--dpi` (300 by default), which
applies the page's declared `/Rotate`; a document that is itself a picture is used as it stands. It is
sent no larger than `--max-side` (2400 by default): a node's picture reader keeps about 300 tokens of a
picture, so nothing above that is seen. The page is asked for `--max-tokens` (4096) with thinking off, at
the address and under the model name the settings' `[local]` section holds (`docs/engines.md`).

### Which way up a page stands

Poppler has already applied what the PDF declared, so what is left is the page a scanner laid down
sideways or upside down without saying so. The run asks the page's own ink three things. The two
projection profiles settle which way its lines run. How its ink lies between a top and a bottom band
settles which way up it stands where the page has a dark title bar to tell by. Where the bar says nothing,
where a text line's own ink sits within its height may.

What the ink cannot settle is settled by reading, and a page is never turned on the ink's word alone. A
page whose lines run across it and whose ink says nothing further is read as it was drawn. Where the ink
does propose a turn, the page is read short (`--probe-tokens`, 256) each way it could stand — the way it
came first, so the turn wins only by reading strictly better — and turned only when it reads as the clearly
better page (`CLEAR_MARGIN` and `CLEAR_ROOM` over a page's score). A turn whose short reading already
stands as a whole page is kept as the reading. The record keeps how each page was settled (`ink-band`,
`read-both`, `-rejected` and so on). Asking the node which way up a page stands was tried and dropped: asked
which of two turns stood a sideways page up, it answered 270 degrees ten times, wrong on the five that
needed 90.

### What counts as a page, and as a loop

A model shown a page it cannot read settles into a loop and repeats one phrase to its token cap, and that
answers more of a page's measure than the page read rightly does. A page is judged by the calls that wrote
its words: the share of repeated letter four-grams (`REPETITION_SHARE`, counting letters and digits only, so
a table's bars and empty cells do not count) and the tokens a character (`RAMBLE_TOKENS_PER_CHAR`). An answer
past either is worth nothing in the comparison and is never kept as a reading. A call cut at its token room
and read again in smaller parts is kept apart as `cut_tokens` and takes no part in that judgement.

### The ways a page is read

The first way is two overlapping parts, an upper and a lower, rejoined where they agree. A node spends
about the same share on a picture whatever its size (a whole page was 242 prompt tokens either way up; two
parts were 242 plus about 260 each), so half a page is seen at twice the detail. On two sample pages the
two-part reading read 2,013 characters against 1,651 and 1,593 against 1,015, and dropped the wrong words
the whole-page reading alone had written; it costs 1.8 times the node time. A part that is itself cut at
its token room is read again in two.

A page that no page came out of is read another way, and only a page every way failed is left unread. The
ways, in order: two parts at the settled turn; the whole page in one call; the whole page at the other turn
the ink offered (a sideways page's other quarter turn, else the half turn); four overlapping strips; and,
only under `--allow-hosted`, the whole page by the hosted backend. A way follows another only where the
earlier one gave no answer, an answer that is a loop, or an answer cut at its token room; a cut answer is
kept as the reading only when no way reads the page whole, and the record says it is truncated.
A page every way failed on is stamped with the engines it was asked of (the nodes that answered the probe and the
model file each serves, and whether the hosted way was allowed); a later read asks it again only when those
engines are not the same, or with `--retry-unread`, and the Markdown says so. A part
that is a loop ends its way at once, since the page is then a loop. The page record keeps `ways`: for each way tried the
turn, the calls, characters, tokens, how it ended and its verdict. A page left unread names them all.

### What a page's answer carries

The page is transcribed as Markdown with its tables kept, in the language it is written in. What is not
printed text is marked where it stands: `[손글씨]` for handwriting and what it says, `[서명]` for a
signature, `[도장]` for a stamp or seal, `[그림]` for a drawing, and `[읽지 못함: reason]` for anything the
engine cannot read. An unclear letter is kept as the page shows it with `⟨확인 필요: reason⟩` after it, so
a reading never guesses a word into being. The counts of these markers are kept per page, and the page is
never failed by them: a page of nothing but a seal is a page that was read.

### The engines a page is shown to

The nodes come from the settings, are asked in that order, and each holds one page at a time; a page that
fails on one node is asked of the next. A node that fails three calls in a row is left alone for ten
minutes and then asked once more, so a node that resets a connection once does not leave the run for good;
the summary names each node's times set aside. `--node` narrows the list. The hosted backend is never
asked in the ordinary ways: these documents carry names, signatures and seals and its words would leave the
machine, so it is the last way of a page and only under `--allow-hosted`.

Before the first page is asked, the run checks every node it was given. It asks `/v1/models` what the node
serves and reads pages under that name — where the settings' name is not served and the node serves one
model, the run takes the served one — and it shows the node a probe picture of known words, which the node
must read back to be asked at all. A node's own health and model answers have been known to deny that it
reads pictures while it read them fine, so only the probe settles it. A node that fails is set aside for
the run with its reason, kept in `read-summary.json` under `engines_checked` together with the node's
engine build and model file from `/props`, so a measurement can name the node, its engine, its model and
the commit it was taken at.

### A file kept in more than one place

The scan records each document's sha256, and `read` uses it: of documents that are byte-for-byte the same
file, the first in path order is read and every other copy shares its reading. The copy gets its own page
record with `shared_from` naming the original, and the summary counts `shared_copies` apart from the
readings the run actually asked. A copy's Markdown is written from its original's record, so a later
correction of the original reaches it.

### What a read leaves

Each document answers into `pages/<doc id>.json`: how it was read, and per page the method, the node and
model that answered, the resolution and the turn applied and how it was settled, the ways tried, the
answer, the marker counts, the tokens and seconds, and the reason for any page that was not read.
`read.log` holds one line per page and `read-summary.json` the counts over the run.

The log and the summary hold no word of any document. What a document says reaches its own page record,
and then the Markdown beside the document.

`read` is resumable at the page: the document's record is written after every page, and a page already
answered, with no error, is kept when the document's size and modification time and the run's `--dpi`,
`--max-side` and `--max-tokens` are unchanged, so a run cut short asks only what it has not read. `--force`
reads every page again, and `--keep-pages` leaves the pictures a page was drawn as under the run folder.

## Mending misread terms

`correct` goes through the page records and asks the same nodes, with no picture, about each page the
engine read: its text, the document and folder name, the terms in `scripts/riskplan-terms.txt` (the labels
of the work plan and the risk-work list, and the work, equipment and safety terms of this kind of
document), and the words that stand two or more times on the document's other pages. The node answers a
list of `{from, to, why}`; the page's text is never sent back whole. A proposal is applied only when
`from` stands on the page as written, touches no mark, changes at most two syllables and no digit or Latin
letter, the new word either contains a listed term or is written elsewhere in the same document, and an
everyday word such as 비해 or 대해 that stands after a particle on the page ("에 비해") is left as it is: a
node asked to choose between the two lines picked the misread one both ways round, so that is held by a rule
and not by the node. Anything else is refused with the condition it failed.

A corrected place reads `new⟨보정: as first read⟩`. The record keeps the engine's `text` untouched and adds
`corrected`, the applied `corrections` with their reasons and the `refused` with the condition each failed;
taking every marker back out of `corrected` gives `text` to the letter. Pages taken from a text layer, and
the pages of a converted document, are never corrected. The record keeps the sha256 of the term file it was
corrected with, and a page already done with that very list is not asked again.

## The Markdown beside a document

`write` leaves `<stem>.md` in each document's own folder for every document of the manifest, read or not
(`a.pdf.md` where two documents in a folder share a stem). The file opens with a header — `generator:
bmo-eye transcribe`, the original's name, sha256 and page count, the run, the commit and the time it was
read — that tells the route its own file; then a reading note in Korean (how many pages were read by which
way, the node, the model and the resolution, the turned pages, the corrections and marks, every page left
unread with its reason and the ways tried, and the original a copy was read from); then each page under
`## N쪽` with a line saying how it was read. A document that could not be opened at all — DRM, a password,
a broken file, a form this route cannot read — still gets a file stating the reason.

A `.md` that does not open with the header is someone else's and is never overwritten: `write-summary.json`
lists it. A file is written under a temporary name in the same folder and then renamed, and a file whose
content would not change is left untouched. The Korean wording of the note stands in
`scripts/transcribe-ko.json`.

## The owner's PC

The PC is reached through the jake hub's control API, the road the unit's speech path uses: the hub's address
and `hub_env` come from the settings' `[speech]` section, the node is named with `--agent`, and the folder
with `--remote`. `fetch` lists the folder with PowerShell through `/exec`, writes the listing to
`remote.jsonl`, and carries each readable file that is new or whose size or time changed through
`/download` into `<run>/mirror/`; a file is accepted only when the sha256 of the bytes that arrived is the
checksum the transfer declares, and anything else is left out and carried again by the next run. Nothing is
deleted on either side, and a `.md` on the PC is listed but never carried. `place` puts each written Markdown
beside its original through `/upload` with its total and checksum, after looking at what stands there: a
file of its own header is replaced (or left as it is when identical), and any other file is left and named
in `place-summary.json`.

## The whole path

`run` is `fetch` (with `--agent`) then `scan`, `read`, `correct`, `write` and `place`, a document at a time:
as each document is read, the same worker corrects it, writes its Markdown beside it and places it, so
files appear while the run goes on; a copy follows its original at once. Each step resumes from its own
record, so a run started again asks no page it already has an answer for. `--no-correct` leaves the
engine's words as read, `--root` reads a folder on this machine.

The full run of the owner's folder is started from the release, apart from any session:

```
systemd-run --user --unit=eye-transcribe --collect \
  ~/.local/share/bmo-eye/deploy/scripts/transcribe.py run \
  --agent <PC agent> --remote '<folder on the PC>' --run <name>
```

and read with `journalctl --user -u eye-transcribe` and the run folder's `read-summary.json`,
`correct-summary.json`, `write-summary.json` and `place-summary.json`. It is stopped and started again
without loss. The script runs on the system's `python3`, as its first line says. The unit needs the four engine
nodes of the settings, Pillow and numpy in that Python, `soffice` with the H2Orestart filter and poppler
(`install.toml`).

## Measured

Nodes n3 to n6, engine Strata strata-q4-lite-serve-0, model file `Qwen4-35B-A3B-Compact-abliterated-mlfix.strata`
(model `qwen4-35b-a3b-compact`), commit d1e1f51, December 11, 2026. The pages are the 199 of the 17
`part1-tp` documents, read before as whole pages.

- Two overlapping parts per page against the stored whole-page reading, on 71 pages read both ways: 58,174
  characters against 51,921, 186 marks against 153, and the same share of words found in no listed term and
  in few other documents (6.1 percent), so the extra text is not noisier. The engine time per page doubled
  (4,028 seconds against 2,103, two calls per page), and 73 pages took 26 minutes of wall time with three
  workers, about 170 pages an hour on a pool shared with other work. That run was stopped by the host for
  lack of memory, not by the route.
- Asking again only the pages that had no reading, by the ladder of ways, with two workers, on copies of four
  earlier runs: `part1-tp` went from 10 unread pages to 1, and the pages the ladder walked this time were read
  after `parts2` and `whole` looped, three by `strips4` and two (in the other copies) by a whole page cut at its room and
  kept as `truncated`; the other copies ended with 3 unread pages (one of `verify-p1-fail`, two of
  `part1-check`) that `parts2`, `whole` at two turns and `strips4` all looped on, each listing its four ways.
  No hosted way was allowed. The 189 pages read before were left unchanged, character for character.
- Planted wrong words (a page of a scaffold plan) on the nodes: 비해 to 비계 and 위범성 to 위험성 were mended
  with the mark, "작년에 비해" was left, and 경품 was not mended to 갱폼 because the node proposed 중량물,
  which the two-syllable rule refuses.

A whole run over a stand-in of the owner's PC (31 documents, 301 pages, jake hub stood in by a local server that runs
the same PowerShell commands) on commit 190071c, nodes n3 to n6, Strata strata-q4-lite-serve-0, model file
`Qwen4-35B-A3B-Compact-abliterated-mlfix.strata`, two documents at a time: every document got its Markdown
beside it (31 of 31, 6 of them naming unread pages), the first start was killed after 36 pages;
the start after the kill asked 223 pages and none of the 36 (259 lines in the log, no page twice). The second
start took 2.7 hours for 223 pages with 601 engine calls, 28 pages read twice, 17 by another way, 6 unread,
381 corrections applied and 422 refused. The hosted way was asked on the unread pages and answered HTTP 402 (the
account could afford 934 tokens of the 4,096 asked), which the Markdown of those pages names. A correction
that replaces a listed term, whole or by its changed syllables, with anything else (설치 for 해체, 인상 for 해체) is refused,
whatever the length of the change.
