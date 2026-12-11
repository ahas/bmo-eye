# Reading a folder of documents into Markdown

`scripts/transcribe.py` is the route that reads a folder of documents and leaves a Markdown file beside
each one. It is an operating task, not a mode: the unit's `read` answers one page at a time for an agent
over the API, while this walks a folder, works through many documents at once and writes files. Like
`scripts/measure.py` and `scripts/ocr.py`, it calls what it needs directly rather than going through the
server, so it needs no unit token and no card.

## The scan

`scan` walks a folder and answers, for every document, how its pages must be read. For a PDF it asks
poppler three things: `pdfinfo` for the page count and each page's size and declared rotation,
`pdftotext -layout` for how much text each page carries, and `pdfimages -list` for the raster lying
under each page. An image file answers with its own geometry and resolution.

A page is taken as text only when the text is the page's own. A page under a raster that covers at least
half of it is a scanned page, and the handful of characters a scanner stamps over such a raster — a
watermark, a machine's mark — is not a text layer, so a scanned page needs real text before its text is
used at all; a page with no covering raster needs only a little. The document's route follows from its
pages: `text`, `image`, `mixed`, `blank`, `empty`, `unsupported` or `error`. The route and the page count
are what the reading step is built on, and the pages a document cannot give as text are the pages an
engine node must be shown.

The scan also answers what the folder is made of: how many documents and pages sit under each site,
period and category folder, how the pages are oriented and what resolution they were scanned at, which
producer wrote them, and which documents are byte-for-byte the same file kept in more than one place.
A document of an extension this route cannot read is listed as `unsupported` rather than skipped, so the
folder's own shape — including anything that needs a converter — is visible in the summary.

## What a scan leaves, and what it never leaves

A run keeps its records under `~/.local/share/bmo/data/eye/transcribe/<run>/`: `manifest.jsonl` with one
row per document, `summary.json` with the counts over the set, and `scan.log` with one line per document.
They stand there and never beside the documents, so a run leaves nothing of itself in the folder it reads.

Nothing a document says is written into any of them. The manifest holds counts, geometry and the document's
own name and place; no text extracted from a page reaches the manifest, the summary or the log. A folder of
documents carrying names, signatures, stamps and handwriting therefore leaves none of what they say in the
records the run makes.

## Re-running

`scan` is resumable: a document the manifest already holds, whose size and modification time have not
changed, is kept as it stands and not looked at again, and each row is written as its document finishes so
an interrupted run keeps what it read. `--force` reads every document again, `--jobs` sets how many
documents are examined at once, and `--include`, `--only` and `--limit` narrow the folder. `--dry-run`
lists what would be read and writes nothing.

## The read

`read` works through a manifest and answers what each page says. A page the scan found to carry a text
layer of its own is taken from the file with `pdftotext -layout`, one page at a time, exactly as it
stands: where a text layer exists it is the page's own writing, and the engine reads the same page worse —
a notice the engine answered as "공공" for "공고" and "임주자" for "입주자" came out of `pdftotext`
right. A page without one is drawn as a picture and shown to an engine node.

A picture is drawn at `--dpi` (300 by default) with `pdftoppm`, which applies the page's declared
`/Rotate`; a document that is itself a picture is used as it stands. It is then sent no larger than
`--max-side` (2400 by default): a node's picture reader keeps about 300 tokens of a picture, so nothing
above that is seen, and the bytes saved are the node's. The page is asked for `--max-tokens` (4096, as
the unit's own `read` gives it) with thinking off, at the address and under the model name the settings'
`[local]` section holds (`docs/engines.md`).

### Which way up a page stands

Poppler has already applied what the PDF declared, so what is left is the page a scanner laid down
sideways or upside down without saying so. The run asks the page's own ink three things. The two
projection profiles settle which way its lines run — text makes peaks across its lines and a flat profile
along them. How its ink lies between a top and a bottom band settles which way up it stands where the page
has a dark title bar to tell by: a work plan standing right answered 0.58 of its ink in the top band and
0.01 in the bottom, and turned the other way those two figures change places. Where the bar says nothing,
where a text line's own ink sits within its height may.

What the ink cannot settle is settled by reading, and a page is never turned on the ink's word alone. A
page whose lines run across it and whose ink says nothing further is read as it was drawn, and turned a
half turn only when it answers nothing. Where the ink does propose a turn, the page is read short each way
it could stand — the way it came first, so the turn wins only by reading strictly better — and turned only
when it reads as the clearly better page (`CLEAR_MARGIN` and `CLEAR_ROOM` over a page's score); a thin edge
leaves the page as it came and the record says so with `-rejected`.

A turn is tried out at `--probe-tokens` (256) before it is read whole, because a page shown the wrong way
up rambles to its token cap, which is minutes of a node; a turn whose short reading already stands as a
page is kept as the reading. Asking the node which way up a page stands was tried and dropped: asked which
of two turns stood a sideways page up, ten times over the sample pages it answered 270 degrees, wrong on
the five that needed 90.

**What a page's score counts is not how much it wrote.** A model shown a page it cannot read settles into
a loop and repeats one phrase to its token cap, and that answers more of a page's measure than the page
read rightly does: the same page standing right gave 369 characters of table, phone numbers and headings
against 4,916 characters of one four-syllable phrase over two lines. Pages read the right way up measure
0.12 to 0.26 on the share of their four-grams that repeat; a loop measures past 0.99. So an answer past
`REPETITION_SHARE` repeated four-grams, or past three tokens a character, is worth nothing at all in the
comparison and is recorded as a page the engine wrote past rather than read.

What is left unsettled is said, not hidden: a page the ink could not place and that answered something
anyway keeps `ink-kept` in its record, and the run's summary counts how many pages were settled which way.

### What a page's answer carries

The page is transcribed as Markdown with its tables kept, in the language it is written in. What is not
printed text is marked where it stands: `[손글씨]` for handwriting and what it says, `[서명]` for a
signature, `[도장]` for a stamp or seal, `[그림]` for a drawing, and `[읽지 못함: reason]` for anything the
engine cannot read. An unclear letter is kept as the page shows it with `⟨확인 필요: reason⟩` after it, so
a reading never guesses a word into being. The counts of these markers are kept per page, and the page is
never failed by them: a page of nothing but a seal is a page that was read.

A page whose answer is cut at its token room is read again in two parts that overlap, and the parts are
joined where they agree.

### The engines a page is shown to

The nodes come from the settings, are asked in that order, and each holds one page at a time; a page that
fails on one node is asked of the next, and a node that fails three calls in a row is set aside for the
run and named in the summary. `--node` narrows the list. The hosted backend is asked only under
`--allow-hosted`, since these documents carry names, signatures and seals and its words would leave the
machine.

Before the first page is asked, the run checks every node it was given. It asks `/v1/models` what the node
serves and reads pages under that name — where the settings' name is not served and the node serves one
model, the run takes the served one — and it shows the node a probe picture of known words, which the node
must read back to be asked at all. A node's own health and model answers have been known to deny that it
reads pictures while it read them fine, so only the probe settles it. A node that fails either step is set
aside for the run with its reason, printed and kept in `read-summary.json` under `engines_checked`; the
check also records each node's engine build and model file from `/props`, so a measurement can name the
node, its engine, its model and the commit it was taken at. The four measured nodes passed the probe in
3.4 s each, reading as `qwen4-35b-a3b-compact` on `Strata strata-q4-lite-serve-0`; two of them carried a
settings' model name they did not serve, which the check replaced.

The run measures itself as it goes: `read-summary.json` holds the calls, seconds and tokens per node.
Over the sample's first 17 documents — 199 pages of mixed size — the four nodes answered 237 pages an
hour, 31.9 s a call with 23 pages read twice while their way up was settled and the nodes busy 72% of the
wall; the figures were taken on `salaryman` at commit `34d7ff5`, every node serving
`qwen4-35b-a3b-compact` (`Qwen4-35B-A3B-Compact-abliterated-mlfix.strata`) on
`Strata strata-q4-lite-serve-0`.

### A file kept in more than one place

The scan records each document's sha256, and `read` uses it: of documents that are byte-for-byte the same
file, the first in path order is read and every other copy shares its reading. The copy gets its own page
record — the same pages, nodes and answers — with `shared_from` naming the original it was drawn from, and
the summary counts `shared_copies` apart from the readings the run actually asked. Over the January folder
of the sample, four copies of four documents cost 59 page readings where 118 pages were answered.

### What a read leaves

Each document answers into `pages/<doc id>.json`: how it was read, and per page the method, the node and
model that answered, the resolution and the turn applied and how it was settled, the answer, the marker
counts, the tokens and seconds, and the reason for any page that was not read. `read.log` holds one line
per page and `read-summary.json` the counts over the run — by method, by node, by how the way up was
settled, the markers over all pages, the characters and tokens, and every page that was not read with its
reason.

The log and the summary hold no word of any document: page numbers, methods, nodes, timings and counts
only — the summary also holds the run-start engine check and the counts of shared copies. What a document
says reaches one file, its own page record, until the Markdown step puts it beside the document.

`read` is resumable at the page: a page already answered, with no error, is kept when the document's size
and modification time and the run's `--dpi`, `--max-side` and `--max-tokens` are unchanged, so a run
interrupted or retried asks only what it has not read. `--force` reads every page again, and
`--keep-pages` leaves the pictures a page was drawn as under the run folder.
