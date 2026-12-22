**English** | [한국어](README.ko.md) | [日本語](README.ja.md) | [简体中文](README.zh-CN.md)

# bmo-eye

The platform's vision unit: one request and answer shape over three modes, each with its own chain of
backends. It holds no model of its own — every mode looks through the platform's vision service, an
OpenAI-compatible API its settings name, none by default, and then through the hosted backends.

| Mode | CLI | What it reads |
| --- | --- | --- |
| watch | `bmo watch` | video: a file, a video or video-page URL, YouTube included; scenes, on-screen text, speech |
| see | `bmo see` | images: photos, screenshots, charts, several at once |
| read | `bmo read` | documents: scans, PDFs, pages of text and tables (OCR) |

Each mode asks its chain in order and answers from the first backend that works: the vision service, then
OpenRouter, then the caller's own model where the caller asks for it and it takes the input natively. Which node
stands behind the vision service is that service's own, and the unit names none.
A video's speech is read on a workbench node's CPU; the vision unit takes no card.
Every agent on the platform looks at an image or a video through bmo-eye first unless told otherwise.

`docs/` holds the canonical statements: the API, the modes and their chains, the engines it looks through,
and the plan. Archive documents and reports for the
owner are written in Korean; `docs/` stays in English.

## Models

The repository holds no weights; it looks through engines that serve an OpenAI-compatible chat API.

| What | Where it comes from | Used for |
|---|---|---|
| A vision-language model | the vision service the settings name, which serves it behind one OpenAI-compatible address and chooses the node that answers itself | see, read and watch's frames |
| A hosted fallback | any OpenAI-compatible provider; this deployment names OpenRouter's `qwen/qwen3.7-flash`, with its key in a saved secret | every mode, when the vision service does not answer |
| Whisper | `faster-whisper` `large-v3` (CTranslate2 int8), fetched into the node's Hugging Face cache | a video's speech |

Each model keeps its own licence; the code here is MIT.

## Layout

| Folder | Holds |
|---|---|
| `crates/` | The Rust workspace: `client` (the types and the HTTP client) and `server` (the routes, the store, the chain, the `bmo-eye` binary and the module that writes the OpenAPI document, printed by its `openapi` example) |
| `docs/` | The index of the documents, the API and the OpenAPI document it generates, the modes and their chains, the engines, the plan, the folder-reading route, and the three tool entries `eye/see`, `eye/read` and `eye/watch` |
| `scripts/` | The route that reads a folder of documents into Markdown, with its term and wording files, and the speech reader the speech node runs |
| `src/` | The repository's own package, which holds no code, only the tests that span the crates |
| `tests/` | The tests that walk the routes against a stand-in vision service, read the media a look is made of and hold the kept OpenAPI document to what the code writes |
| `deploy/` | The user unit the deployment restarts and watches |

At the root stand the Cargo workspace, the tool host's manifest `tool.toml` with the schemas its entries name
(beside it, as the host requires), the testbed's `testbed.toml`, `install.toml` (what installing the unit on a fresh machine needs) and `CLAUDE.md`.
