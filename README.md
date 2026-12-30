**English** | [한국어](README.ko.md) | [日本語](README.ja.md) | [简体中文](README.zh-CN.md)

# bmo-eye

The platform's vision unit: one request and answer shape over three modes. It holds no model of its own — every
mode asks the agent the platform keeps for reading pictures, whose provider and model are picked in the console.

| Mode | CLI | What it reads |
| --- | --- | --- |
| watch | `bmo watch` | video: a file, a video or video-page URL, YouTube included; scenes, on-screen text, speech |
| see | `bmo see` | images: photos, screenshots, charts, several at once |
| read | `bmo read` | documents: scans, PDFs, pages of text and tables (OCR) |

Each mode asks the picture reader, then the caller's own model where the caller asks for it and it takes the
input natively. A picture reader that cannot answer says why, and where its agent is picked.
A video's speech is read on a workbench node's CPU; the vision unit takes no card.
Every agent on the platform looks at an image or a video through bmo-eye first unless told otherwise.

`docs/` holds the canonical statements: the API, the modes and their chains, the engines it looks through,
and the plan. Archive documents and reports for the
owner are written in Korean; `docs/` stays in English.

## Models

The repository holds no weights and names no picture model.

| What | Where it comes from | Used for |
|---|---|---|
| A picture-reading model | the agent `picture-reader` of the platform's model gateway | see, read and watch's frames |
| Whisper | `faster-whisper` `large-v3` (CTranslate2 int8), fetched into the node's Hugging Face cache | a video's speech |

Each model keeps its own licence; the code here is MIT.

## Layout

| Folder | Holds |
|---|---|
| `crates/` | The Rust workspace: `client` (the types and the HTTP client) and `server` (the routes, the store, the chain, the `bmo-eye` binary and the module that writes the OpenAPI document, printed by its `openapi` example) |
| `docs/` | The index of the documents, the API and the OpenAPI document it generates, the modes and their chains, the engines, the plan, the folder-reading route, and the three tool entries `eye/see`, `eye/read` and `eye/watch` |
| `scripts/` | The route that reads a folder of documents into Markdown, with its term and wording files, and the speech reader the speech node runs |
| `src/` | The repository's own package, which holds no code, only the tests that span the crates |
| `tests/` | The tests that walk the routes against a stand-in model gateway, read the media a look is made of and hold the kept OpenAPI document to what the code writes |
| `deploy/` | The user unit the deployment restarts and watches |

At the root stand the Cargo workspace, the tool host's manifest `tool.toml` with the schemas its entries name
(beside it, as the host requires), the testbed's `testbed.toml`, `install.toml` (what installing the unit on a fresh machine needs) and `CLAUDE.md`.
