# The three modes and their chains

bmo-eye reads an image, a document or a video and answers a question about it. One mode names what is read,
and each mode has its own chain of backends. The request and answer shape is the same for all of them
(`docs/api.md`).

| Mode | CLI | Reads | The engine it is answered by |
|---|---|---|---|
| `see` | `bmo see` | images: photos, screenshots, charts, several at once | the vision service, else a hosted backend |
| `read` | `bmo read` | documents: scans, PDFs, pages of text and tables | the vision service, else a hosted backend |
| `watch` | `bmo watch` | video: a file, a video or video-page URL, YouTube included; scenes, on-screen text, speech | the vision service for the frames, else a hosted backend; the speech node's CPU for the speech |

The engines are `docs/engines.md`. No mode has a model of its own: every mode reaches the vision service the
settings name and the hosted backends, and the vision unit itself holds no weights and no card.

## The rule every mode follows

- **The chain is the vision service where the settings name one, then OpenRouter where
  `hosted.openrouter.enabled` is on, then, for `watch` alone, Gemini where `hosted.gemini.enabled` is on, then
  the caller.** It is asked in order, and the first backend that answers answers the look. A rung that cannot be
  reached, that answers no 2xx, or that fails, is recorded and the next is asked. The look's `chain` is the whole
  attempt (`docs/api.md`, 「The chain report」).
- **A look that names a backend asks that one alone,** then the caller. `backend: vision` asks the vision service
  the settings name; `backend: openrouter`, or a `model` named alone, asks OpenRouter, for that model or else the
  settings' one. A named backend the settings do not offer is `skipped` with its reason, and nothing stands in
  for it.
- **The vision service is one address and places the look itself.** The unit names no node and keeps no pool: a
  look is sent to the service, which queues it however long it reads and answers when it is done. With no
  `[vision]` section named the chain starts at the hosted backends.
- **The pictures a look sends bound what it is answered from:** a few images in a `see` or `read`, a handful of
  frames in a `watch`.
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
image is sent as it stands, base64 as one `data:` URL part; what the backend makes of its size is its own.

**The chain**

| Order | Backend | Answers |
|---|---|---|
| 1 | `vision`, the service the settings name | the answer, from the service's model |
| 2 | `openrouter` | the answer, from the model the settings name |
| 3 | `caller` | hands the images over |

**What it answers with.** A sentence or a few, in the language of the question; code, numbers and names as
they stand in the picture.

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
| 1 | `vision`, the service the settings name | the transcription |
| 2 | `openrouter` | the transcription |
| 3 | `caller` | hands the pages over |

**What it answers with.** The page's text, top to bottom, with its headings and list marks. A table comes
back as a markdown table. `pages` carries one entry per page read. The transcription's accuracy is the
vision service's model's.

**The answer's room.** A page's transcription is answered in up to 4096 tokens, enough for a dense page of a
table or a list; `maxTokens` bounds it per look to 8192 at most. Where a page still reaches the cap, the text
it wrote is kept, marked `truncated` on the answer or on that page's `pages` entry, so the page is not lost
to the look.

**A hard page is the mode's limit.** A dense page, a folded page, handwriting or a phone photo of a page is
read worse than a clean scan, and how much worse is the model the vision service serves. The mode
answers anyway, and the caller reads what came back; it never answers with an empty transcript in place of
one, and a page it could not read is answered as a failed rung with the reason.

## watch: video

A video is read as frames and as speech. The frames go to the chain's first backend as pictures; the speech
goes to the speech node's CPU and comes back as a transcript; the answer is written from both.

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

**The frame budget bounds the look.** Each frame is a picture the backend reads, so a minute of video is
answered from a dozen frames, not sixty: the default `maxFrames` is 12. `frames.count`, `frames.fps` and
`frames.tokensPerFrame` say what was actually sent.

**Speech.** The audio track is extracted and read on the speech node's CPU by faster-whisper `large-v3` int8, in the
video's language, with timestamps; `speech.text` is the transcript and `speech.model` names the model. A
video with no audio, or with `speech: false`, answers `speech` null. The transcript goes into the prompt the
frames are asked with, after the English question under an English label, so the answer rests on what was
said as well as on what was shown; the transcript itself stands in the video's language.

**The chain**

| Order | Backend | Answers |
|---|---|---|
| 1 | `vision`, the service the settings name | the answer, from the frames and the transcript |
| 2 | `openrouter` | the answer, from the frames and the transcript, from the model the settings name |
| 3 | `gemini` | the video natively, where a key is configured and the source is a link or an upload |
| 4 | `caller` | hands the source over, for a video a caller's own model takes |

- **The `gemini` rung is skipped with no key,** and skipped for a path on the service's own machine, which a
  hosted API cannot reach.
- **The `caller` rung is skipped for any video over 30 seconds** or any source the caller's transport cannot
  carry.

## Which mode a caller uses

- **A picture of a screen, a scene or a person: `see`.** The question decides what is wanted.
- **A page of text or a table: `read`.** It answers the text itself, which a `see` answer only paraphrases.
- **Anything that moves: `watch`.** One moment of a video read as an image is a `see` look on an extracted
  frame, which is the honest way to ask about that moment.

An agent looks at an image or a video through bmo-eye first unless its instruction says otherwise; what it
does with the answer is its own. The rule that places the tool and tells the agents so is the part of
`docs/plan.md` that still stands open.
