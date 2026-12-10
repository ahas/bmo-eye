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
