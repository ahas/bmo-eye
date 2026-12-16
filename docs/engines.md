# The engines the vision unit looks through

bmo-eye holds no model of its own. It looks through the vision service its settings name, an OpenAI-compatible
chat server that reads pictures, then through the hosted backends, and it reads a video's speech on the CPU of a
node reached through the jake hub. This document states what that service must offer, how a picture reaches it,
and where the vision unit itself stands.

## The vision service

The settings' `[vision]` section names one service: the `address` its API answers on through `/v1`, the `model`
it serves and the `key_file` holding its bearer key. No service is named by default: with no `[vision]` section
every look starts at the hosted backends.

The service answers OpenAI's `/v1/chat/completions` with a vision-language model, and `/v1/models` is where
`GET /modes` reads whether it serves the model the settings name. Which node stands behind it, how many there
are, and how a look is queued and placed among them are the service's own: the unit holds no node list, sends
each look to the service alone, and records no node in the look (`docs/modes.md`). What a picture costs there in
tokens and in time is likewise its own, and nothing of this unit is installed on it.

## How a picture reaches the service

A caller sends a picture as OpenAI's `image_url` part — a `data:` URL, an `http(s)` URL, or a path the service
itself reaches — or as an Anthropic image block. bmo-eye sends a `data:` URL, base64 of the file as it stands,
and the request body reaches the model unchanged.

Two settings are not optional:

- **Thinking is off:** `chat_template_kwargs.enable_thinking` is `false`. A model that leaves it on spends
  its answer on the thought and returns no answer at all. The field is the vision service's own: OpenRouter
  ignores it, and is asked with its own `reasoning` setting turned off instead (`docs/api.md`, 「The chain
  report」).
- **`max_tokens` is set:** the answer's length is the caller's to bound, and a document's transcription
  needs the room. A `read` look writes 4096 tokens by default, 8192 at most through `maxTokens`; `see` and
  `watch` write 600. A service that reaches its cap with words written still answers: the text is kept and
  marked `truncated`, not failed.

A look waits for the service's answer however long it takes; a caller holds the route open with `waitMs` and
reads the look again until it ends.

## The speech workbench

Three things a look needs that the vision service does not give:

| What | Where | Card | Why there |
|---|---|---|---|
| `ffmpeg` | the service's machine | none | cutting a video into frames and its audio track |
| `faster-whisper` `large-v3` int8 | the speech node, an environment prepared with `scripts/whisper.py`, CPU, and 2.9 GiB of weights in the node's model cache | none | reading a video's speech |
| `yt-dlp` | the service's machine, `~/.local/share/bmo/data/eye/venv` | none | fetching a YouTube link or a video page's file |

Speech is read on the node's CPU: 81 s for a 66 s clip and 537 s for an 11 min 32 s one, as measured. It
takes no card and no VRAM, so a video's speech never competes with the vision service. It does take the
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
| the vision service | the address the settings' `[vision]` section names, none by default, its model and the bearer key in the same section |
| the speech node | the hub agent `speech.agent` names, through the jake hub's control API |
| OpenRouter | `https://openrouter.ai/api/v1`, the settings' `hosted.openrouter.address`; the key in `~/.local/share/bmo/data/env/openrouter.key`; the model the settings' `hosted.openrouter.model` names, none by default, and with the rung on and no model named the service does not start |
| Gemini | configured by no key on this machine; a key named needs `hosted.gemini.model` beside it, or the service does not start |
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
(`bmo pocket put .tool --placed --service bmo-eye`, `docs/plan.md` 「The tool」).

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

## The card

**The vision unit is not a card occupant.** It takes no turn, loads no weights and holds nothing on any
card.

The card master holds no placement for it, the repository has no declaration file, and the card rules do
not name `eye`.

## What this set does not do

- **Precise OCR of a hard page.** A folded, handwritten or low-resolution page is read worse than a clean
  scan, and how much worse is the model the vision service serves.
- **A long video at a high frame rate.** `maxFrames` bounds the frames one look sends, so a minute of video
  is answered from a handful of frames, not sixty.
- **Speech through the vision service.** It reads pictures and text only; the speech is the speech node's CPU.
