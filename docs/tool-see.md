# The `eye/see` entry

Look at one picture and answer a question about it. The picture is read by the agent agency keeps for reading pictures
(`docs/modes.md`), so nothing of the vision unit itself runs a model.

Call it with a path on this machine — the path a room's message note names — and the question you want
answered, in English. The answer comes back in the language the question was asked in, with the model that
answered it in the structured part.

```
bmo use eye/see --arg path=/home/…/image.jpg --arg question="What does the sign say?"
```

- **A path of this machine is read where your own account reaches:** your agent's work folder, and the kept
  files, the pictures and the outbox of the rooms you stand in. A path beyond them is answered `path-outside:
  the path is not one of the caller's own`, which says nothing of whether a file stands there. Lay the file in
  one of those folders, or name an https address, and call again.
- **The question is written in English.** One written in another language is put into English by the
  platform's translator before a model reads it, never refused, and the answer still comes back in the
  language the question was written in.
- **What it is good at:** a screenshot's fields and numbers, a photo of a sign or a receipt, a chart's
  largest bar. It describes; for a page of text use `eye/read`.
- **What it costs:** the picture goes as one picture part of one request, and the answer is one line to a
  paragraph.
- **When the agent cannot answer:** the look is handed to you. The answer says so, gives your question and
  the picture's path, carries the picture itself where it is small enough to send, and ends with why no
  answer came; look at the picture yourself and answer. Called from a shell, where nobody looks, the call
  answers an error with every rung's reason instead (`docs/api.md`, 「Handing the input to the caller」).
