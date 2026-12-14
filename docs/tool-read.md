# The `eye/read` entry

Read a document and answer its text: a scan, a page image, a table, or a PDF read page by page.

```
bmo use eye/read --arg path=/home/…/scan.png
```

- **A path of this machine is read where your own account reaches:** your agent's work folder, and the kept
  files, the pictures and the outbox of the rooms you stand in. A path beyond them is answered `path-outside:
  the path is not one of the caller's own`, which says nothing of whether a file stands there. Lay the file in
  one of those folders, or name an https address, and call again.
- **The answer is the text itself,** top to bottom, with headings and list marks, and a table as markdown.
  Left out, the question transcribes the page as it stands; a question asks something of it instead.
- **`backend` and `model` pick who reads the document:** `backend` is `local` or `openrouter`, and `model` an
  OpenRouter model id, which alone asks OpenRouter. The named backend is the only one asked, for every page; left
  out, the settings' order is followed.
- **The question is written in English.** One written in another language is put into English by the
  platform's translator before a model reads it, never refused, and the answer still comes back in the
  language the question was written in.
- **A PDF is read page by page.** `pages` narrows it (`1,3,5`), and the answer's `pages` carries one entry
  per page read.
- **One page's answer has room for a dense table or list.** It writes up to 4096 tokens where `maxTokens`
  is left out, and `maxTokens` bounds it to 8192 at most. A page that still reaches its cap is not dropped:
  the text it wrote comes back, and the answer, or that page's entry in `pages`, carries `truncated: true`.
- **When no backend can answer:** the document is handed to you: the answer gives the question and the
  file's path, with a page image itself where it is small enough to send, and why every backend failed. Open
  the file yourself and read it. Called from a shell, the call answers an error with every backend's reason
  instead (`docs/api.md`, 「Handing the input to the caller」).
- **What it is good at:** clean Korean documents, forms and tables. A folded, handwritten or photographed
  page is read worse: 300 tokens is the whole picture's budget on the node's reader.
