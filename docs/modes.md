# The three modes and their chains

bmo-eye reads an image, a document or a video and answers a question about it. One mode names what is read,
and each mode has its own chain of backends. The request and answer shape is the same for all of them
(`docs/api.md`).

| Mode | CLI | Reads | The engine it is answered by |
|---|---|---|---|
| `see` | `bmo see` | images: photos, screenshots, charts, several at once | a local engine node, else a hosted backend |
| `read` | `bmo read` | documents: scans, PDFs, pages of text and tables | a local engine node, else a hosted backend |
| `watch` | `bmo watch` | video: a file, a video or video-page URL, YouTube included; scenes, on-screen text, speech | a local engine node for the frames, else a hosted backend; the speech node's CPU for the speech |

The engines are `docs/engines.md`. No mode has a model of its own: every mode reaches the local engine nodes the
settings name and the hosted backends, and the vision unit itself holds no weights and no card.

## The rule every mode follows

- **The chain is the settings' local nodes in their order, then OpenRouter where `hosted.openrouter.enabled`
  is on, then, for `watch` alone, Gemini where `hosted.gemini.enabled` is on, then the caller.** It is asked in
  order, and the first backend that answers answers the look. A rung that cannot
  be reached, or that fails, is recorded and the next is asked. The look's `chain` is the whole attempt
  (`docs/api.md`, 「The chain report」).
- **A look that names a backend asks that one alone,** then the caller. `backend: local` asks the settings' local
  nodes; `backend: openrouter`, or a `model` named alone, asks OpenRouter, for that model or else the settings'
  one. A named backend the settings do not offer is `skipped` with its reason, and nothing stands in for it.
- **The local nodes are one pool, and each look is sent to an idle node.** Every node the `[local]` section
  names reads one look at a time: a look is sent to a free node and waits while every node reads one, so as
  many looks are answered at once as there are nodes and the rest wait their turn. A node that fails is
  recorded and the next idle node is asked. No node is named by default, and then the chain starts at the
  hosted backends. In the measured set the first node carries the general pack, the best at Korean, and the
  nodes after it the Coder pack.
- **A picture is 300 tokens and seconds of the node's CPU.** That is what bounds a look: a few images in a
  `see` or `read`, a handful of frames in a `watch`.
- **An answer cut at its token cap is kept where it wrote words.** The text written is the answer, marked
  `truncated`, and its rung is `answered` with the cap as its reason; under `format: json` only a cut answer
  that still reads as a JSON document is kept. A backend that writes no words at all, or that ends for any
  other reason, has failed its rung, and the next is asked.
- **The caller's own model is the last rung,** and only when the look's `handOff` says it takes the input
  natively. That rung does not answer: it hands the source to the caller, which looks itself. A look that
  does not ask for it ends `failed` with every rung's reason where nothing else answered.
- **A model is asked in English.** A question is written in English; one written in another language is put
  into English by the gate's translator (`docs/engines.md`, 「The gate」) before any rung is asked, and the
  look still runs where the gate cannot be reached, with the question as it was written. Nothing is refused
  for its language, and the look keeps the question as the caller wrote it.
- **A look is answered in the language it was asked in.** A question put into English carries the
  instruction to answer in the language it was written in, so the answer comes back in that language. A
  look that names no question is asked the mode's own English question and answered in English. A document
  read by `read` is transcribed as it stands, in its own language. The question, where absent, is the one each
  mode's section gives.
- **A mode refuses what it does not read** with 422 `unsupported-source`, naming the mode and the source.

## see: images

Images are read as they are, up to sixteen in one look, in one request. A chart, a screenshot and a photo
are the same input; what differs is the question.

**The question,** where absent, is "Describe what this picture shows."

**What it takes.** PNG, JPEG and WebP, up to 20 MiB each; an animated image is read at its first frame. The
image is sent as it stands: the node's reader scales it to the picture it encodes, 300 tokens at most.

**The chain**

| Order | Backend | Answers |
|---|---|---|
| 1 | `local`, an idle node among those the settings name | the answer, from the node's model |
| 2 | `openrouter` | the answer, from the model the settings name |
| 3 | `caller` | hands the images over |

**What it answers with.** A sentence or a few, in the language of the question; code, numbers and names as
they stand in the picture. What the measured nodes give is in `docs/engines.md`: a chart's largest bar
and its value, a screenshot's order number and amount, a sign's road name and its two numbers, a receipt's
shop, business number and total — each answered correctly.

## read: documents

A document is read for its text: a scan, a PDF page, an image of a table. The answer is the text itself, in
the document's own order, and a table as markdown where `tables` is true.

**The question,** where absent, is "Transcribe the text of this document from top to bottom, exactly as it stands."

**What it takes.** PDF, PNG, JPEG and TIFF, up to 16 sources and 20 MiB each. A PDF is read page by page;
`pages` narrows it. A PDF with a text layer is still read as an image: what the caller wants is what the
page shows.

**The chain**

| Order | Backend | Answers |
|---|---|---|
| 1 | `local`, an idle node among those the settings name | the transcription |
| 2 | `openrouter` | the transcription |
| 3 | `caller` | hands the pages over |

**What it answers with.** The page's text, top to bottom, with its headings and list marks. A table comes
back as a markdown table. `pages` carries one entry per page read. The transcription's accuracy is the
node's: a clean Korean scan was read with one wrong word in thirteen lines, and a table of five rows
exactly, on the general pack's node.

**The answer's room.** A page's transcription is answered in up to 4096 tokens, enough for a dense page of a
table or a list; `maxTokens` bounds it per look to 8192 at most. Where a page still reaches the cap, the text
it wrote is kept, marked `truncated` on the answer or on that page's `pages` entry, so the page is not lost
to the look.

**A hard page is the mode's limit.** 300 tokens is the whole picture's budget, so a dense page, a folded
page, handwriting or a phone photo of a page is read worse than the clean scans measured here. The mode
answers anyway, and the caller reads what came back; it never answers with an empty transcript in place of
one, and a page it could not read is answered as a failed rung with the reason.

## watch: video

A video is read as frames and as speech. The frames go to a local engine node as pictures; the speech goes to
the speech node's CPU and comes back as a transcript; the answer is written from both.

**The question,** where absent, is "Say what this video shows and what it reports."

**What it takes**

| Input | How it is read |
|---|---|
| a YouTube link | `yt-dlp` on the service's machine downloads it at 720p at most, then it is read as a file |
| an `https` URL to a video file | fetched by the service itself, then read as a file |
| an `https` URL to a video page | downloaded to a file by the same `yt-dlp`, then read as a file |
| an uploaded or local file | read where it stands |

- **An address is fetched directly when it serves a media type the look can read,** the content type or
  the URL's extension saying video, audio, image or PDF.
- **A page address is pulled with `yt-dlp` instead:** the page of a host known to hold a video
  (instagram.com, tiktok.com, x.com, twitter.com, facebook.com, vimeo.com, threads.net), and any other
  address whose bytes come back as something a look cannot read, the HTML page of a login wall being
  the common one. The extractor decides what the address holds; an address it cannot resolve fails the
  look with its reason.

**Frames.** `fps` frames are taken from each second, from `startS` to `endS`, up to `maxFrames`; where
`fps` would take more than `maxFrames`, frames are taken evenly across the span instead, and `frames.fps`
reports the rate that was used. A frame is a JPEG at its own size, at most 1280 pixels on its long edge.

**The frame budget is the reader's.** A picture costs about 300 tokens and several seconds of a node's CPU
to encode, so a minute of video is answered from a dozen frames, not sixty: the default `maxFrames` is 12.
`frames.count`, `frames.fps` and `frames.tokensPerFrame` say what was actually sent.

**Speech.** The audio track is extracted and read on the speech node's CPU by faster-whisper `large-v3` int8, in the
video's language, with timestamps; `speech.text` is the transcript and `speech.model` names the model. A
video with no audio, or with `speech: false`, answers `speech` null. The transcript goes into the prompt the
frames are asked with, after the English question under an English label, so the answer rests on what was
said as well as on what was shown; the transcript itself stands in the video's language.

**The chain**

| Order | Backend | Answers |
|---|---|---|
| 1 | `local`, an idle node among those the settings name | the answer, from the frames and the transcript |
| 2 | `openrouter` | the answer, from the frames and the transcript, from the model the settings name |
| 3 | `gemini` | the video natively, where a key is configured and the source is a link or an upload |
| 4 | `caller` | hands the source over, for a video a caller's own model takes |

- **The `gemini` rung is skipped with no key,** and skipped for a path on the service's own machine, which a
  hosted API cannot reach.
- **The `caller` rung is skipped for any video over 30 seconds** or any source the caller's transport cannot
  carry.

## What a picture costs the text path

A picture is read on the node's CPU, before the engine prefills, and takes nothing from the card. Measured
on the general pack's node, a text-only request answered four times on an idle node and four times while a `read`
look of four pages was being answered by the same node:

| The node | Wall | Generated |
|---|---|---|
| idle | 0.9–2.3 s | 46–59 tokens/s |
| while four pages were being read | 6.3–10.5 s | 40–51 tokens/s |

The card's rows do not move: the tokens per second stay in the node's own spread. What moves is the queue —
a picture is a request like any other, and a text request behind it waits for the reader. So a caller that
mixes text and pictures on one node pays the pictures in waiting, not in the text's speed. The reading
itself was 2.7 s for a screenshot, 2.9 s for a photo and 5.2 s for a scan, each including the model's
answer.

## Which mode a caller uses

- **A picture of a screen, a scene or a person: `see`.** The question decides what is wanted.
- **A page of text or a table: `read`.** It answers the text itself, which a `see` answer only paraphrases.
- **Anything that moves: `watch`.** One moment of a video read as an image is a `see` look on an extracted
  frame, which is the honest way to ask about that moment.

An agent looks at an image or a video through bmo-eye first unless its instruction says otherwise; what it
does with the answer is its own. The rule that places the tool and tells the agents so is the part of
`docs/plan.md` that still stands open.
