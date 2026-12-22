"""The vision service and the hosted backend: who is asked, and the check before the first page."""
from __future__ import annotations

import base64
import collections
import concurrent.futures
import dataclasses
import json
import os
import tempfile
import time
import tomllib
import urllib.error
import urllib.request
from pathlib import Path


OPENROUTER_ADDRESS = "https://openrouter.ai/api/v1"
DEFAULT_TIMEOUT = 300      # a page is waited for however long the vision service takes, its queue included
# The words a node must read back from a probe picture before the run shows it a page. A node's `/health`
# answered `images: false` and its `/v1/models` answered text-only modalities while it read pictures fine,
# so nothing but a picture it reads settles whether a node reads.
PROBE_TEXT = "TESTER 4873 PAGE"
PROBE_PROMPT = ("Read the words printed on this picture exactly as they stand. "
                "Answer with those words and nothing else.")
PROBE_ANSWER_TOKENS = 64   # the room a probe answer is given: it has a handful of words to say


class ReadError(Exception):
    """A page the run cannot answer, with the reason a person can read and the calls it cost."""

    def __init__(self, message: str, calls: int = 1):
        super().__init__(message)
        self.calls = calls


@dataclasses.dataclass
class Backend:
    """One engine a page is shown to: the vision service, or a hosted backend once it is allowed."""

    kind: str
    name: str
    url: str
    model: str
    key_file: str
    thinking_off: dict
    _key: str | None = dataclasses.field(default=None, repr=False, compare=False)

    def key(self) -> str:
        if self._key is None:
            path = Path(os.path.expanduser(self.key_file))
            self._key = path.read_text(encoding="utf-8").strip()
        return self._key


def load_backends(settings_path: str, allow_hosted: bool) -> tuple[list[Backend], list[str]]:
    """The engine the settings name, and what the run skipped and why."""
    notes: list[str] = []
    path = Path(os.path.expanduser(settings_path))
    if not path.is_file():
        return [], [f"no settings at {path}"]
    try:
        raw = tomllib.loads(path.read_text(encoding="utf-8"))
    except (tomllib.TOMLDecodeError, OSError) as exc:
        return [], [f"settings {path}: {type(exc).__name__}: {exc}"]

    backends: list[Backend] = []
    vision = raw.get("vision") or {}
    if not (vision.get("address") and vision.get("model")):
        notes.append("the settings name no [vision] service")
    else:
        address = str(vision["address"]).rstrip("/")
        backends.append(Backend("vision", "vision", f"{address}/chat/completions",
                                str(vision["model"]), str(vision.get("key_file") or ""),
                                {"chat_template_kwargs": {"enable_thinking": False}}))
    if allow_hosted:
        hosted = (raw.get("hosted") or {}).get("openrouter") or {}
        if hosted.get("enabled"):
            address = str(hosted.get("address") or OPENROUTER_ADDRESS).rstrip("/")
            backends.append(Backend("hosted", "openrouter", f"{address}/chat/completions",
                                    str(hosted.get("model") or ""), str(hosted.get("key_file") or ""),
                                    {"reasoning": {"enabled": False}}))
        else:
            notes.append("the hosted backend is asked but the settings do not enable it")
    return backends, notes


class BackendPool:
    """The engines a run may ask, their calls and failures counted; no seat is held and nothing is set
    aside, for the one service queues its own nodes."""

    def __init__(self, backends: list[Backend]):
        self._backends = backends
        self._failures = {backend.name: 0 for backend in backends}
        self._calls: collections.Counter = collections.Counter()
        self._seconds: collections.Counter = collections.Counter()
        self._tokens_out: collections.Counter = collections.Counter()

    def acquire(self, kind: str = "vision") -> Backend | None:
        """The engine of this kind, or None where none is named."""
        for backend in self._backends:
            if backend.kind == kind:
                return backend
        return None

    def release(self, backend: Backend, ok: bool, seconds: float = 0.0,
                output_tokens: int = 0) -> None:
        self._calls[backend.name] += 1
        self._seconds[backend.name] += seconds
        self._tokens_out[backend.name] += output_tokens
        if ok:
            self._failures[backend.name] = 0
        else:
            self._failures[backend.name] += 1

    def report(self) -> dict:
        return {"calls": dict(self._calls), "seconds": {k: round(v, 1) for k, v in self._seconds.items()},
                "output_tokens": dict(self._tokens_out), "failures": dict(self._failures)}


def ask_backend(backend: Backend, pictures: list[Path], prompt: str, max_tokens: int,
                timeout: int) -> dict:
    """One picture read by one engine, as the unit's own `read` sends it (docs/engines.md)."""
    content: list[dict] = [{"type": "text", "text": prompt}]
    for path in pictures:
        kind = "png" if path.suffix.lower() == ".png" else "jpeg"
        data = base64.b64encode(path.read_bytes()).decode("ascii")
        content.append({"type": "image_url", "image_url": {"url": f"data:image/{kind};base64,{data}"}})
    body = {"model": backend.model, "messages": [{"role": "user", "content": content}],
            "max_tokens": max_tokens, "temperature": 0, "stream": False}
    body.update(backend.thinking_off)
    request = urllib.request.Request(
        backend.url, data=json.dumps(body).encode("utf-8"),
        headers={"content-type": "application/json", "authorization": f"Bearer {backend.key()}"})
    started = time.time()
    try:
        with urllib.request.urlopen(request, timeout=timeout) as response:
            payload = json.load(response)
    except urllib.error.HTTPError as exc:
        detail = exc.read().decode("utf-8", "replace")[:200] if exc.fp else str(exc)
        raise ReadError(f"{backend.name} HTTP {exc.code}: {detail}") from exc
    except (urllib.error.URLError, TimeoutError, OSError) as exc:
        raise ReadError(f"{backend.name}: {type(exc).__name__}: {exc}") from exc
    except json.JSONDecodeError as exc:
        raise ReadError(f"{backend.name}: the answer did not read: {exc}") from exc

    choice = (payload.get("choices") or [{}])[0]
    message = choice.get("message") or {}
    text = message.get("content") or ""
    finish = choice.get("finish_reason")
    timings = payload.get("timings") or {}
    usage = payload.get("usage") or {}
    prompt_tokens = timings.get("prompt_n", usage.get("prompt_tokens"))
    output_tokens = timings.get("predicted_n", usage.get("completion_tokens"))
    if not text.strip():
        reason = message.get("reasoning_content")
        raise ReadError(f"{backend.name} answered no words"
                        + (f" (it thought {len(reason)} characters)" if reason else f" ({finish})"))
    return {"text": text, "finish": finish, "seconds": round(time.time() - started, 1),
            "prompt_tokens": prompt_tokens, "output_tokens": output_tokens}


def ask_engine(pool: BackendPool, pictures: list[Path], prompt: str, max_tokens: int,
               timeout: int, kind: str = "vision") -> dict:
    """One picture read by the engine of this kind.

    The hosted backend is asked only where the caller names it: its words leave this machine.
    """
    backend = pool.acquire(kind)
    if backend is None:
        raise ReadError(f"no {kind} engine is named")
    started = time.time()
    answer: dict | None = None
    reason: str | None = None
    try:
        answer = ask_backend(backend, pictures, prompt, max_tokens, timeout)
    except ReadError as exc:
        reason = str(exc)
    except Exception as exc:  # a service that answers oddly must not stop the run over one page
        reason = f"{type(exc).__name__}: {exc}"
    finally:
        # The call is counted whatever it did, so the run's totals stand.
        pool.release(backend, ok=answer is not None, seconds=time.time() - started,
                     output_tokens=(answer or {}).get("output_tokens") or 0)
    if answer is None:
        raise ReadError(reason)
    answer["backend"] = backend.name
    answer["kind"] = backend.kind
    answer["model"] = backend.model
    return answer


# ---------------------------------------------------------------- the run-start engine check

def node_get(backend: Backend, suffix: str, timeout: int) -> dict:
    """One GET to a node's own address, beside the chat URL the settings give it."""
    root = backend.url.split("/v1/")[0]
    request = urllib.request.Request(root + suffix,
                                     headers={"authorization": f"Bearer {backend.key()}"})
    try:
        with urllib.request.urlopen(request, timeout=timeout) as response:
            return json.load(response)
    except urllib.error.HTTPError as exc:
        detail = exc.read().decode("utf-8", "replace")[:200] if exc.fp else str(exc)
        raise ReadError(f"{backend.name} HTTP {exc.code}: {detail}") from exc
    except (urllib.error.URLError, TimeoutError, OSError) as exc:
        raise ReadError(f"{backend.name}: {type(exc).__name__}: {exc}") from exc
    except json.JSONDecodeError as exc:
        raise ReadError(f"{backend.name}: the answer did not read: {exc}") from exc


def make_probe_picture(work: Path) -> Path:
    """A white card with the probe's words printed on it, enlarged so a picture reader sees them."""
    from PIL import Image, ImageDraw
    line = Image.new("L", (8, 8), "white")
    left, top, right, bottom = ImageDraw.Draw(line).textbbox((0, 0), PROBE_TEXT)
    width, height = right - left + 16, bottom - top + 16
    picture = Image.new("L", (width, height), "white")
    ImageDraw.Draw(picture).text((8 - left, 8 - top), PROBE_TEXT, fill=0)
    picture = picture.resize((width * 8, height * 8), Image.NEAREST)
    path = work / "probe.png"
    picture.save(path)
    return path


def check_backend(backend: Backend, probe_png: Path, timeout: int) -> dict:
    """What the service serves and whether it reads a picture: the models it serves first, then the probe's words."""
    info = {"served": [], "model": backend.model, "probe": None, "seconds": None}
    started = time.time()
    try:
        served = [str(model.get("id"))
                  for model in node_get(backend, "/v1/models", timeout).get("data") or []
                  if model.get("id")]
        info["served"] = served
        if not served:
            info["probe"] = "the service serves no model"
            return info
        if backend.model not in served:
            info["probe"] = (f"the settings name {backend.model}, the service serves "
                             + ", ".join(served))
            return info
        answer = ask_backend(backend, [probe_png], PROBE_PROMPT, PROBE_ANSWER_TOKENS, timeout)
        read_back = " ".join(answer["text"].split()).upper()
        if PROBE_TEXT in read_back:
            info["probe"] = "ok"
        else:
            info["probe"] = f"the probe picture answered: {answer['text'].strip()[:120]}"
    except ReadError as exc:
        info["probe"] = str(exc)
    except Exception as exc:  # a service that answers oddly is set aside with what it did, not a stack trace
        info["probe"] = f"{type(exc).__name__}: {exc}"
    info["seconds"] = round(time.time() - started, 1)
    return info


def check_engines(backends: list[Backend], timeout: int) -> tuple[list[Backend], dict]:
    """Ask the service what it serves and to read a probe picture; keep the service that reads it."""
    services = [backend for backend in backends if backend.kind == "vision"]
    if not services:
        return backends, {}
    work = Path(tempfile.mkdtemp(prefix="eye-probe-"))
    try:
        probe_png = make_probe_picture(work)
        with concurrent.futures.ThreadPoolExecutor(max_workers=len(services)) as threads:
            infos = list(threads.map(lambda backend: check_backend(backend, probe_png, timeout), services))
    finally:
        for leftover in work.glob("*"):
            leftover.unlink(missing_ok=True)
        work.rmdir()
    report = {backend.name: info for backend, info in zip(services, infos)}
    good = [backend for backend in backends
            if backend.kind != "vision" or report[backend.name]["probe"] == "ok"]
    return good, report
