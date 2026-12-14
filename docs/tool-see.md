# The `eye/see` entry

Look at one picture and answer a question about it. The picture is read by the local engine nodes the
service's settings name, else a hosted backend (`docs/modes.md`), so nothing of the vision unit itself runs a model.

Call it with a path on this machine — the path a room's message note names — and the question you want
answered, in English. The answer comes back in the language the question was asked in, with the backend and
the node that answered it in the structured part.

```
bmo use eye/see --arg path=/home/…/image.jpg --arg question="What does the sign say?"
```

- **A path of this machine is read where your own account reaches:** your agent's work folder, and the kept
  files, the pictures and the outbox of the rooms you stand in. A path beyond them is answered `path-outside:
  the path is not one of the caller's own`, which says nothing of whether a file stands there. Lay the file in
  one of those folders, or name an https address, and call again.
- **`backend` and `model` pick who reads the picture:** `backend` is `local` or `openrouter`, and `model` an
  OpenRouter model id, which alone asks OpenRouter. The named backend is the only one asked; left out, the
  settings' order is followed.
- **The question is written in English.** One written in another language is put into English by the
  platform's translator before a model reads it, never refused, and the answer still comes back in the
  language the question was written in.
- **What it is good at:** a screenshot's fields and numbers, a photo of a sign or a receipt, a chart's
  largest bar. It describes; for a page of text use `eye/read`.
- **What it costs:** a picture is about 300 tokens of the node's context and a few seconds of its CPU, and
  the answer is one line to a paragraph in about three to six seconds.
- **When no backend can answer:** the look is handed to you. The answer says so, gives your question and
  the picture's path, carries the picture itself where it is small enough to send, and ends with why every
  backend failed; look at the picture yourself and answer. Called from a shell, where nobody looks, the call
  answers an error with every backend's reason instead (`docs/api.md`, 「Handing the input to the caller」).
