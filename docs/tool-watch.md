# The `eye/watch` entry

Look at a video and answer a question about it, with what is said in it: a file on this machine, or an
https address of a video file or of a page that holds one, YouTube, Instagram reels and the like.

```
bmo use eye/watch --arg path=https://www.youtube.com/watch?v=… --arg question="What does the report say?"
```

- **A path of this machine is read where your own account reaches:** your agent's work folder, and the kept
  files, the pictures and the outbox of the rooms you stand in. A path beyond them is answered `path-outside:
  the path is not one of the caller's own`, which says nothing of whether a file stands there. Lay the file in
  one of those folders, or name an https address, and call again.
- **The question is written in English.** One written in another language is put into English by the
  platform's translator before a model reads it, never refused, and the answer still comes back in the
  language the question was written in.
- **`backend` and `model` pick who reads the frames and the transcript:** `backend` is `vision` or `openrouter`,
  and `model` an OpenRouter model id, which alone asks OpenRouter. The named backend is the only one asked; left
  out, the settings' order is followed. The speech is read on the speech node either way.
- **Frames and speech are read apart.** A dozen frames go to the chain's first backend as pictures; the audio is
  read by faster-whisper on the speech node's CPU and put into the prompt with the frames.
- **A video with nothing said is no failure:** no sound track, or a track with no words, answers `speech` null.
  Speech that could not be transcribed sets `speechFailed`, and a second line beside the answer says so.
- **The frame budget bounds the look:** each frame is a picture the backend reads, so
  `maxFrames` (12 by default) decides what a minute of video is answered from. `fps` is the ceiling, not a
  promise: frames are taken evenly across the span when the count would take more.
- **A minute of video takes about a minute,** most of it the speech model and the frames' reading.
- **A video is never handed to you.** No harness here reads a video in a tool's answer, so where no backend
  can answer, the call answers an error with every backend's reason.
