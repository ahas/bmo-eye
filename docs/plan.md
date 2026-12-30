# The plan, and what of it stands

The vision unit holds no model of its own: the pictures are read by the agent agency keeps for
reading them. This document states what stands now.

## What stands

| Part | Where it stands |
|---|---|
| the API | `docs/api.md` and the `docs/openapi.json` its own types generate, served by `bmo-eye` on the operations machine at `127.0.0.1:7435` |
| the modes and their chains | `docs/modes.md`, one chain per mode over the same agent |
| the engines it looks through | `docs/engines.md`: the picture reader, and the speech node's CPU for speech |
| the server | `crates/server`, the binary `bmo-eye`, with the store and the chain |
| the client | `crates/client`, the types and the HTTP client the command and the tests use |
| the command | `bmo see`, `bmo read`, `bmo watch`, and `bmo eye looks`, `bmo eye look`, `bmo eye modes` |
| the unit | `bmo-eye.service` on the operations machine, enabled, its health `bmo-eye health` |
| the tools | `eye/see`, `eye/read` and `eye/watch`, placed with the tool host by the deployment, and the one line `eye.when` in every agent's brain that says when to reach for them (`deploy/brain-holder.toml`) |
| the chat line | the chat agent's image note reads the picture through `bmo see` (agency `prompts/agents/chat/manual.md`) |
| the tests | `tests/api.rs`, a module of the one test target `tests/main.rs`: a stand-in model gateway and the routes walked against it |

The server holds no weights, no card and no VRAM: a look is answered by the picture reader's model, and the vision
unit's own cost is a request on the network and an ffmpeg process for a video.

## The tool

`tool.toml` at the repository's root declares three entries, one per mode, and each is answered by the same
binary's `tool` word: the call comes on standard input as the tool host's protocol states it, and the
answer is the look as `eye/see`, `eye/read` and `eye/watch` carry it.

| Entry | Takes | Answers |
|---|---|---|
| `eye/see` | `path`, `question` | the look: the answer's text, the backend that answered and what it cost |
| `eye/read` | `path`, `question`, `pages`, `maxTokens` | the look: the transcription page by page |
| `eye/watch` | `path`, `question`, `fps`, `maxFrames`, `speech` | the look: the answer, its frames and its speech |

Each entry names its source where the call is made, and a source of this machine is judged there against the
ground of the account the call acts for before any look is asked (`docs/api.md`, 「What a caller asks」); a
handed-off look's picture is opened by that same ground, and no path is opened twice by two hands.

A run whose session record says its model reads the mode's material asks `eye/see` and `eye/read` for the
hand-off, and a look the agent does not answer comes back to it as its material, the question and every rung's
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

## The server

One binary, `bmo-eye`, a Rust workspace at this repository's root.

- **Shape.** `crates/server` holds the routes, the store and the chain; `crates/client` the types and the
  HTTP client; the binary's first word is the noun `eye`, which is how `bmo` hands it a command.
- **The store** is SQLite in `~/.local/share/bmo/data/eye/`: looks, uploads and the event table. An upload's
  bytes stand in the same folder, named by its id.
- **The chain** is code, not configuration: each mode's chain is the list `docs/modes.md` states, and each
  rung answers whether it takes the look and what it answers. A rung that is not set up shows as `unconfigured`.
- **The picture reader** is asked through the model gateway as `agent:picture-reader` (`docs/engines.md`); the
  pictures go as `data:` URLs.
- **The video path** is ffmpeg on the service's machine for frames and audio, and the speech node's CPU whisper, reached
  through the jake hub's control API, for the speech. Neither touches a card.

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
`--pages`, `--language` and `--max-tokens` carry the mode's options; every verb takes
`--question`, `--wait` and `--json`. `--max-tokens` is `read`'s alone, and bounds one page's answer: 4096 where it is left out, 8192 at most. A
verb waits for its look to end and prints it then; `--wait 0` prints the look as it stands at once instead. A look
that ended `failed` exits non-zero with the reason.
