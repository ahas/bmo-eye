# The plan, and what of it stands

The vision unit holds no model of its own: the pictures are read by the vision service its settings name and
by hosted backends. This document states what stands now and what is still to build.

## What stands

| Part | Where it stands |
|---|---|
| the API | `docs/api.md` and the `docs/openapi.json` its own types generate, served by `bmo-eye` on the operations machine at `127.0.0.1:7435` |
| the modes and their chains | `docs/modes.md`, one chain per mode over the same vision service and hosted backends |
| the engines it looks through | `docs/engines.md`: the vision service, and the speech node's CPU for speech |
| the server | `crates/server`, the binary `bmo-eye`, with the store, the chain and the four backends |
| the client | `crates/client`, the types and the HTTP client the command and the tests use |
| the command | `bmo see`, `bmo read`, `bmo watch`, and `bmo eye looks`, `bmo eye look`, `bmo eye modes` |
| the unit | `bmo-eye.service` on the operations machine, enabled, its health `bmo-eye health` |
| the tools | `eye/see`, `eye/read` and `eye/watch`, placed with the tool host by the deployment, and the one line `eye.when` in every agent's brain that says when to reach for them (`deploy/brain-holder.toml`) |
| the chat line | the chat agent's image note reads the picture through `bmo see` (agency `prompts/agents/chat/manual.md`) |
| the tests | `tests/api.rs`, a module of the one test target `tests/main.rs`: a stand-in vision service and the routes walked against it |

The server holds no weights, no card and no VRAM: a look is answered by the vision service or a hosted backend, and the vision
unit's own cost is a request on the network and an ffmpeg process for a video.

## What is still to build

1. **A suite that answers a look per mode.** `testbed.toml` runs the workspace's tests; a test that answers
   one look per mode against the samples of `docs/modes.md` still wants writing, and it can only run where
   the vision service is reachable.
2. **A hard document,** as 「What is still to measure」 below says.

## The tool

`tool.toml` at the repository's root declares three entries, one per mode, and each is answered by the same
binary's `tool` word: the call comes on standard input as the tool host's protocol states it, and the
answer is the look as `eye/see`, `eye/read` and `eye/watch` carry it.

| Entry | Takes | Answers |
|---|---|---|
| `eye/see` | `path`, `question`, `backend`, `model` | the look: the answer's text, the backend that answered and what it cost |
| `eye/read` | `path`, `question`, `pages`, `maxTokens`, `backend`, `model` | the look: the transcription page by page |
| `eye/watch` | `path`, `question`, `fps`, `maxFrames`, `speech`, `backend`, `model` | the look: the answer, its frames and its speech |

Each entry names its source where the call is made, and a source of this machine is judged there against the
ground of the account the call acts for before any look is asked (`docs/api.md`, 「What a caller asks」); a
handed-off look's picture is opened by that same ground, and no path is opened twice by two hands.

A run whose session record says its model reads the mode's material asks `eye/see` and `eye/read` for the
hand-off, and a look no backend answers comes back to it as its material, the question and every rung's
reason, so the agent looks itself; a call from a shell or a schedule, one from a run on a text-only model,
and every `eye/watch` call, answers such a look as an error (`docs/api.md`, 「Handing the input to the
caller」).

The deployment places the binary, the manifest and the schemas with the tool host once the service answers
(`bmo pocket put . --service bmo-eye --allow room.tools`), so the entries stand from the flip onward and an
agent reaches them by name where its line shows them and with `bmo use eye/see` where it does not. Each entry
is unbounded to the tool host: a call waits for its look to end, however long the node takes to answer.

Once the service answers, the deployment also declares this unit's holder `eye` with the brain:
`deploy/brain-holder.toml` holds its one standing line, `eye.when`, which tells every agent when to reach for
the three tools, while how each is called stays its manual's. Taking the repository off the machine withdraws
the holder again, and a machine with no brain passes both steps.

## The chat line

A picture that arrives in a room reaches the chat agent with the note that names the file, and the agent's
manual tells it what to do with that note. That paragraph is where the picture is sent through bmo-eye: it
names `bmo see <path> -q <question>` as the way to read the picture, keeps the program's own Read tool
as the fallback for the day the command cannot be reached, and leaves the decision to answer to the same
line as before. The change stands in the agency's `prompts/agents/chat/manual.md` and is live when the
agency is deployed.

## The server

One binary, `bmo-eye`, a Rust workspace at this repository's root.

- **Shape.** `crates/server` holds the routes, the store and the chain; `crates/client` the types and the
  HTTP client; the binary's first word is the noun `eye`, which is how `bmo` hands it a command.
- **The store** is SQLite in `~/.local/share/bmo/data/eye/`: looks, uploads and the event table. An upload's
  bytes stand in the same folder, named by its id and its sha256.
- **The chain** is code, not configuration: each mode's chain is the list `docs/modes.md` states, and each
  backend answers one trait — whether it takes a look's sources, how it reads them, and what it answers. A
  backend that is not configured answers `unconfigured` and is skipped.
- **The vision backend** stands where the settings' `[vision]` section names the service's address, model and
  key file; none is named by default. A look is sent to that one address, and which node behind it answers, and
  how the look is queued among them, is the service's own (`docs/modes.md`). It sends the pictures as
  `data:` URLs with thinking off.
- **The video path** is ffmpeg on the service's machine for frames and audio, and the speech node's CPU whisper, reached
  through the jake hub's control API, for the speech. Neither touches a card.
- **The hosted backends** are called by the service itself: OpenRouter with the key the data root holds, and
  Gemini where a key is configured.

**Acceptance:** every route of `docs/api.md` answers its documented codes, and the three modes answer a look
end to end on real inputs with the backend and the time recorded. Both are met: a screenshot, a photo of a
receipt, a document scan and a one-minute video each answered by the `vision` rung, and `cargo test` green over
the routes.

## The command

The vision unit is the platform's eye group, and its three verbs are first-class commands: the binary declares
`eye`, `see`, `read` and `watch` when asked `nouns`, so the platform hands `bmo see`, `bmo read` and `bmo watch`
straight to it. The same verbs stand under the unit's own noun as well, and `bmo eye` carries the looks and the
modes beside them.

| Command | Does |
|---|---|
| `bmo see <source>… -q <question>` | creates a `see` look and prints its answer |
| `bmo read <source>… [-q <question>]` | creates a `read` look and prints the transcription |
| `bmo watch <source> -q <question>` | creates a `watch` look and prints its answer |
| `bmo eye see` / `bmo eye read` / `bmo eye watch` | the same three verbs under the unit's own noun |
| `bmo eye looks` | lists the looks, newest first |
| `bmo eye look <lookId>` | prints one look |
| `bmo eye modes` | prints the chains and what stands behind each rung |

A source of this machine named on the command is judged by the folders the receiver answers for the hand running
it — the account's own ground, and a step whose ground cannot be read is refused — while a source that is an
address opens no folder and is answered with no ground, as `docs/api.md`, 「What a caller asks」 states.

`--json` prints the member or the page exactly as the API answers it; `--format`, `--fps`, `--max-frames`,
`--pages`, `--language`, `--max-tokens`, `--backend` and `--model` carry the mode's options; every verb takes the
last two. `--max-tokens` is `read`'s alone, and bounds one page's answer: 4096 where it is left out, 8192 at most. A
verb waits for its look to end and prints it then; `--wait 0` prints the look as it stands at once instead. A look
that ended `failed` exits non-zero with the reason.

## What this build must not cost

- **The text path of what serves the model.** A picture takes nothing from the card and nothing from a text
  row's tokens per second; how the vision service queues a picture behind its own text is the service's concern,
  not the unit's.
- **A card.** Nothing of the vision unit takes a turn (`docs/engines.md`, 「The card」).
- **A new model.** No weight is downloaded: the pictures are read by the vision service that already stands, and
  the speech by the whisper model prepared on the speech node.

## What is still to measure

- **A hard document:** a folded page, handwriting, a phone photo — what the model the vision service serves
  does when the page is not clean.
