# The engines the vision unit looks through

bmo-eye holds no model of its own. It asks the model gateway for the agent agency keeps for reading pictures,
and it reads a video's speech on the CPU of a node reached through the jake hub. This document states what is
asked, how a picture reaches it, and where the vision unit itself stands.

## The picture reader

A look is one OpenAI chat completion of the model `agent:picture-reader`, sent to the gateway the settings'
`[gateway]` section names (`address`, `key_file`; by default the gateway on this machine under its own key).
Which provider and model answer, whether it thinks and what stands in when it fails are that agent's settings,
picked in the console; the unit names no model. `GET /v1/models/agent:picture-reader` says which model would
answer now, or why none would.

## How a picture reaches it

bmo-eye sends a picture as OpenAI's `image_url` part, a `data:` URL of the file as it stands.

**`max_tokens` is set:** the answer's length is the caller's to bound, and a document's transcription needs the
room. A `read` look writes 4096 tokens by default, 8192 at most through `maxTokens`; `see` and `watch` write
600. An answer that reaches its cap with words written still answers: the text is kept and marked `truncated`,
not failed.

A look waits for the answer however long it takes; a caller holds the route open with `waitMs` and reads the
look again until it ends.

## The speech workbench

Three things a look needs that the picture reader does not give:

| What | Where | Card | Why there |
|---|---|---|---|
| `ffmpeg` | the service's machine | none | cutting a video into frames and its audio track |
| `faster-whisper` `large-v3` int8 | the speech node, an environment prepared with `scripts/whisper.py`, CPU, and 2.9 GiB of weights in the node's model cache | none | reading a video's speech |
| `yt-dlp` | the service's machine, `~/.local/share/bmo/data/eye/venv` | none | fetching a YouTube link or a video page's file |

Speech is read on the node's CPU: 81 s for a 66 s clip and 537 s for an 11 min 32 s one, as measured. It
takes no card and no VRAM, so a video's speech never competes with the picture reader. It does take the
node's cores and RAM beside whatever else lives there, so a long video is read at the speed the node has
spare.

The speech node is the hub agent the settings' `speech.agent` names; none is named by default, and speech
stands only once one is. It is reached through the jake hub's control API, the only road to it. The service
carries the audio with the hub's upload, runs the installed whisper on the node with no card turn, and
reads the transcript back.

## Where the vision unit stands

`bmo-eye` runs on the operations machine and holds no card and no model:

| What | Where |
|---|---|
| the server | `127.0.0.1:7435`, `bmo-eye.service` |
| the release | `~/.local/share/bmo-eye/deploy`, the one path every caller uses |
| the settings | the file `BMO_EYE_SETTINGS` names, else `eye/settings.toml` under `BMO_DATA_DIR` (`~/.local/share/bmo/data/eye/settings.toml`, linked into the release); with neither variable, or no file there, or with no `listen`, `root` or `token_file` in it, the service does not start |
| its store | `~/.local/share/bmo/data/eye/`, SQLite and the uploads' bytes |
| the model gateway | the settings' `gateway.address`, `http://127.0.0.1:18030` by default, its key in the file `gateway.key_file` names, `~/.local/share/bmo/data/env/llm-gateway.key` by default |
| the speech node | the hub agent `speech.agent` names, through the jake hub's control API |
| the gate | the settings' `gate.address`, none by default, and its token in the file `gate.token_file` names, `~/.local/share/bmo/data/env/gate.token` by default |

The service needs no GPU, no VRAM and no card turn. A look is answered by the first backend of its chain that
answers, and the eye service never stops, starts or yields anything on a node.

**The unit** is `bmo-eye.service`, a user unit of the operations machine, marked `X-BMO-Deploy=bot` so every deployment
restarts it and waits on its health. Its `ExecStart` runs `bmo-eye serve` from the release, and
`bmo-eye health` — the same binary — is what the deployment's health command runs. `bmo eye` finds the
binary through the link `~/.local/bin/bmo-eye`, which the deployment makes before the flip, so the noun is
served from any line on the machine.

**The deployment** is the repository's own (`testbed.toml`, `[deploy]`): the release at
`~/.local/share/bmo-eye/deploy`, the settings linked from the data root, the unit restarted, the health
waited on, and then the repository's tool placed with the tool host
(`bmo pocket put . --service bmo-eye --allow room.tools`, `docs/plan.md`, 「The tool」).

## The gate

A question reaches a model in English (`docs/modes.md`). The vision unit does not tell languages apart or
translate itself: a question holding a letter outside the Latin script is handed to the gate's translations
route (bmo-gate's `docs/api.md`, 「Translations」) with English as its language, and the gate decides which of
its parts stand in another language and puts those into English. The call is bounded at two minutes, since the
gate's translator works through a queue.

The gate is asked under the unit's identity key where the data root holds one, and once more under the gate's
token when it refuses that key with 401 or 403; with no key, under the token.

- **What goes on:** the gate's whole reading; a reading it could render only in part, as it answered it; and
  the question as written where the settings name no gate, the gate does not answer in time, or it answers
  anything but a reading. Each of these is told once in the service's log, and none refuses the look.
- **The answer's language:** a question put into English is followed by the instruction to answer in the
  language it was written in, named by the script its letters are written in: Hangul for Korean, kana for
  Japanese, Han characters alone for Chinese.
- **What the unit's own text is:** the modes' default questions, and the label over a video's transcript, are
  English.

## What this set does not do

- **Precise OCR of a hard page.** A folded, handwritten or low-resolution page is read worse than a clean
  scan, and how much worse is the picture reader's model.
- **A long video at a high frame rate.** `maxFrames` bounds the frames one look sends, so a minute of video
  is answered from a handful of frames, not sixty.
- **Speech through the picture reader.** It reads pictures and text only; the speech is the speech node's CPU.
