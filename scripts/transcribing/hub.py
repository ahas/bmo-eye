"""Documents carried to and from the owner's PC through the hub."""
from __future__ import annotations

import argparse
import base64
import concurrent.futures
import datetime
import hashlib
import json
import os
import sys
import threading
import tomllib
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

from transcribing.common import now, run_folder, tally, write_json
from transcribing.scan import IMAGE_SUFFIXES, OFFICE_SUFFIXES, SIDECAR_SUFFIXES, readable_suffix
from transcribing.markdown import own_markdown


# ------------------------------------------------ the owner's PC, through the jake hub's control API

TRANSFER_CHUNK = 1 << 20   # the bytes of an upload sent in one piece of the request body
FETCH_SUFFIXES = IMAGE_SUFFIXES | OFFICE_SUFFIXES | {".pdf"}


class HubError(Exception):
    """The hub refused, or the machine behind it did not do what was asked."""


class Hub:
    """The hub's control API, reached the way the unit's own speech path reaches it: its address and token from the settings."""

    def __init__(self, settings_path: str, agent: str):
        raw = tomllib.loads(Path(os.path.expanduser(settings_path)).read_text(encoding="utf-8"))
        speech = raw.get("speech") or {}
        self.url = str(speech.get("hub") or "http://127.0.0.1:8791").rstrip("/")
        env_file = Path(os.path.expanduser(str(speech.get("hub_env") or "~/.local/share/jake/hub.env")))
        token = ""
        for line in env_file.read_text(encoding="utf-8").splitlines():
            if line.startswith("JAKE_CONTROL_TOKEN="):
                token = line.split("=", 1)[1].strip()
        if not token:
            raise HubError(f"{env_file}: no JAKE_CONTROL_TOKEN")
        self._token = token
        self.agent = agent

    def events(self, route: str, query: dict, body: bytes | None = None, content_type: str = "application/json",
               timeout: int = 600):
        """The server-sent events a control call answers with, as (event, data) pairs."""
        address = f"{self.url}{route}?" + urllib.parse.urlencode(dict(query, agent=self.agent))
        request = urllib.request.Request(address, data=body if body is not None else b"{}", method="POST",
                                         headers={"authorization": f"Bearer {self._token}",
                                                  "content-type": content_type})
        try:
            response = urllib.request.urlopen(request, timeout=timeout)
        except urllib.error.HTTPError as exc:
            detail = exc.read().decode("utf-8", "replace")[:200] if exc.fp else str(exc)
            raise HubError(f"the hub answered {exc.code}: {detail}") from exc
        except (urllib.error.URLError, TimeoutError, OSError) as exc:
            raise HubError(f"the hub: {type(exc).__name__}: {exc}") from exc
        with response:
            name, data = None, []
            for raw in response:
                line = raw.decode("utf-8", "replace").rstrip("\r\n")
                if not line:
                    if name is not None:
                        try:
                            yield name, json.loads("\n".join(data) or "null")
                        except json.JSONDecodeError:
                            yield name, None
                    name, data = None, []
                elif line.startswith("event:"):
                    name = line[6:].strip()
                elif line.startswith("data:"):
                    data.append(line[5:].lstrip())

    def exec(self, command: str, shell: str = "powershell") -> bytes:
        """A command run on the machine, its standard output returned; any other outcome is an error."""
        out = bytearray()
        code = None
        for name, data in self.events("/exec", {}, json.dumps({"shell": shell, "command": command}).encode("utf-8")):
            if name == "stdout":
                out += base64.b64decode(data["chunk"]["base64"])
            elif name == "stderr":
                continue
            elif name == "exit":
                code = data.get("code")
            elif name in ("ended", "error"):
                raise HubError(f"the command did not run: {(data or {}).get('reason') or (data or {}).get('message')}")
        if code != 0:
            raise HubError(f"the command exited with {code}")
        return bytes(out)

    def exec_json(self, command: str):
        """A command that answers its JSON as base64 of UTF-8 text, so no code page changes a word of it."""
        raw = self.exec(command).strip()
        return json.loads(base64.b64decode(raw).decode("utf-8-sig"))

    def download(self, remote: str, target: Path) -> tuple[str, int]:
        """One file carried here; accepted only when the bytes arrived hash to the checksum the transfer declares."""
        target.parent.mkdir(parents=True, exist_ok=True)
        tmp = target.with_name(f".{target.name}.part-{threading.get_ident()}")
        digest = hashlib.sha256()
        size = 0
        declared = None
        try:
            with open(tmp, "wb") as handle:
                for name, data in self.events("/download", {"path": remote}):
                    if name == "chunk":
                        piece = base64.b64decode(data["chunk"]["base64"])
                        handle.write(piece)
                        digest.update(piece)
                        size += len(piece)
                    elif name == "completed":
                        declared = data
                    elif name in ("error", "ended"):
                        raise HubError(f"the download failed: {(data or {}).get('message') or (data or {}).get('reason')}")
            if declared is None:
                raise HubError("the download never completed")
            if digest.hexdigest() != declared.get("checksum") or size != declared.get("total"):
                raise HubError("the bytes that arrived do not match the checksum the transfer declared")
            os.replace(tmp, target)
            return digest.hexdigest(), size
        finally:
            tmp.unlink(missing_ok=True)

    def upload(self, remote: str, data: bytes) -> None:
        """One file put on the machine; done only when the hub says the write was verified."""
        digest = hashlib.sha256(data).hexdigest()
        done = False
        for name, answer in self.events("/upload", {"path": remote, "total": len(data), "checksum": digest},
                                        data, "application/octet-stream"):
            if name == "completed":
                done = (answer or {}).get("checksum") == digest
            elif name in ("error", "ended"):
                raise HubError(f"the upload failed: {(answer or {}).get('message') or (answer or {}).get('reason')}")
        if not done:
            raise HubError("the upload was not confirmed")


def ps_quote(value: str) -> str:
    """A PowerShell single-quoted string."""
    return "'" + value.replace("'", "''") + "'"


def ps_json(script: str) -> str:
    """A script whose last value is answered as base64 of its JSON in UTF-8."""
    return ("$ErrorActionPreference = 'Stop'\n" + script + "\n"
            "[Console]::Out.Write([Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($answer)))\n")


def list_remote(hub: Hub, remote: str) -> list[dict]:
    """Every file under the folder on the PC: its path under it, its size and its modification time in UTC."""
    script = ps_json(
        f"$root = (Get-Item -LiteralPath {ps_quote(remote)}).FullName.TrimEnd([char]92, [char]47)\n"
        "$items = @(Get-ChildItem -LiteralPath $root -Recurse -File -Force | ForEach-Object {\n"
        "  [pscustomobject]@{ rel = ($_.FullName.Substring($root.Length).TrimStart([char]92, [char]47) -replace '\\\\', '/');\n"
        "                    size = $_.Length; mtime = $_.LastWriteTimeUtc.ToString('o') } })\n"
        "$answer = ConvertTo-Json -InputObject $items -Compress")
    return hub.exec_json(script) or []


def remote_join(remote: str, rel: str) -> str:
    separator = "\\" if "\\" in remote else "/"
    return remote.rstrip("\\/") + separator + rel.replace("/", separator)


def safe_rel(rel: str) -> Path | None:
    parts = [part for part in rel.split("/") if part]
    if not parts or any(part in (".", "..") for part in parts):
        return None
    return Path(*parts)


def fetch_wanted(rel: str) -> bool:
    name = rel.rsplit("/", 1)[-1]
    return (not name.startswith((".", "~$"))
            and Path(name).suffix.lower() in FETCH_SUFFIXES and Path(name).suffix.lower() not in SIDECAR_SUFFIXES)


def cmd_fetch(args: argparse.Namespace) -> int:
    out = run_folder(args)
    out.mkdir(parents=True, exist_ok=True)
    try:
        hub = Hub(args.settings, args.agent)
        listing = list_remote(hub, args.remote)
    except (HubError, OSError, tomllib.TOMLDecodeError) as exc:
        print(f"fetch: {exc}", file=sys.stderr)
        return 1
    mirror = out / "mirror"
    state_path = out / "fetched.json"
    state = json.loads(state_path.read_text(encoding="utf-8")) if state_path.is_file() else {}
    with open(out / "remote.jsonl", "w", encoding="utf-8") as handle:
        for item in listing:
            handle.write(json.dumps(item, ensure_ascii=False) + "\n")
    wanted = [item for item in listing if fetch_wanted(item["rel"])]
    if args.only:
        wanted = [item for item in wanted if args.only.lower() in item["rel"].lower()]
    if args.limit:
        wanted = wanted[:args.limit]
    suffixes = tally([{"suffix": Path(item["rel"]).suffix.lower() or "(none)"} for item in listing], "suffix")
    no_way = {suffix: count for suffix, count in suffixes.items()
              if suffix != ".md" and not readable_suffix(suffix)}
    todo = []
    for item in wanted:
        known = state.get(item["rel"])
        local = safe_rel(item["rel"])
        if local is None:
            continue
        if not (known and known["size"] == item["size"] and known["mtime"] == item["mtime"]
                and (mirror / local).is_file()):
            todo.append(item)
    print(f"remote files {len(listing)}  to carry {len(wanted)}  already here {len(wanted) - len(todo)}  "
          f"carrying {len(todo)}")
    if no_way:
        print("no way to read: " + ", ".join(f"{suffix} x{count}" for suffix, count in no_way.items()))
    lock = threading.Lock()
    failed: list[dict] = []
    carried = 0

    def carry(item: dict) -> None:
        nonlocal carried
        local = mirror / safe_rel(item["rel"])
        try:
            digest, size = hub.download(remote_join(args.remote, item["rel"]), local)
        except (HubError, OSError) as exc:
            with lock:
                failed.append({"rel": item["rel"], "reason": str(exc)[:200]})
            return
        stamp = datetime.datetime.fromisoformat(item["mtime"].replace("Z", "+00:00")).timestamp()
        os.utime(local, (stamp, stamp))
        with lock:
            state[item["rel"]] = {"size": item["size"], "mtime": item["mtime"], "sha256": digest}
            carried += 1
            write_json(state_path, state)

    with concurrent.futures.ThreadPoolExecutor(max_workers=max(1, args.fetch_jobs)) as threads:
        list(threads.map(carry, todo))
    summary = {"at": now(), "agent": args.agent, "remote": args.remote, "remote_files": len(listing),
               "wanted": len(wanted), "carried": carried, "failed": failed, "no_way_to_read": no_way,
               "by_extension": suffixes}
    write_json(out / "fetch-summary.json", summary)
    print(f"carried {carried}, failed {len(failed)}")
    for item in failed[:10]:
        print(f"  failed: {item['rel']}: {item['reason']}")
    return 0 if not failed else 1


def check_remote(hub: Hub, remote: str, rels: list[str]) -> dict[str, dict]:
    """For each path under the PC's folder: whether a file stands there, how it starts, and its sha256."""
    wanted = base64.b64encode(json.dumps(rels, ensure_ascii=False).encode("utf-8")).decode("ascii")
    script = ps_json(
        f"$root = (Get-Item -LiteralPath {ps_quote(remote)}).FullName.TrimEnd([char]92, [char]47)\n"
        f"$rels = @([Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('{wanted}')) | ConvertFrom-Json)\n"
        "$sha = [Security.Cryptography.SHA256]::Create()\n"
        "$found = @(foreach ($rel in $rels) {\n"
        "  $path = Join-Path $root ($rel -replace '/', [IO.Path]::DirectorySeparatorChar)\n"
        "  if (Test-Path -LiteralPath $path -PathType Leaf) {\n"
        "    $bytes = [IO.File]::ReadAllBytes($path)\n"
        "    [pscustomobject]@{ rel = $rel; exists = $true;\n"
        "      head = [Text.Encoding]::UTF8.GetString($bytes, 0, [Math]::Min(200, $bytes.Length));\n"
        "      sha256 = ([BitConverter]::ToString($sha.ComputeHash($bytes)) -replace '-', '').ToLower() }\n"
        "  } else { [pscustomobject]@{ rel = $rel; exists = $false; head = ''; sha256 = '' } }\n"
        "})\n"
        "$answer = ConvertTo-Json -InputObject $found -Compress")
    return {item["rel"]: item for item in hub.exec_json(script) or []}


def place_files(hub: Hub, remote: str, files: list[tuple[str, Path]]) -> dict:
    """Markdown files put beside their originals on the PC; a file there that is not this route's is left and named."""
    result = {"placed": [], "unchanged": [], "refused": [], "failed": []}
    for start in range(0, len(files), 40):
        batch = files[start:start + 40]
        try:
            found = check_remote(hub, remote, [rel for rel, _ in batch])
        except HubError as exc:
            result["failed"] += [{"rel": rel, "reason": str(exc)[:200]} for rel, _ in batch]
            continue
        for rel, local in batch:
            there = found.get(rel) or {}
            data = local.read_bytes()
            if there.get("exists"):
                if not own_markdown(there.get("head") or ""):
                    result["refused"].append({"rel": rel, "reason": "a file of someone else stands there"})
                    continue
                if there.get("sha256") == hashlib.sha256(data).hexdigest():
                    result["unchanged"].append(rel)
                    continue
            try:
                hub.upload(remote_join(remote, rel), data)
                result["placed"].append(rel)
            except HubError as exc:
                result["failed"].append({"rel": rel, "reason": str(exc)[:200]})
    return result


def merge_place(total: dict, part: dict) -> None:
    for key in total:
        total[key] += part[key]


def cmd_place(args: argparse.Namespace) -> int:
    out = run_folder(args)
    summary_path = out / "write-summary.json"
    if not summary_path.is_file():
        print(f"no write summary at {summary_path}; run write first", file=sys.stderr)
        return 2
    written = json.loads(summary_path.read_text(encoding="utf-8")).get("files") or []
    files = [(item["md_rel"], Path(item["md"])) for item in written if item.get("own")]
    try:
        hub = Hub(args.settings, args.agent)
    except (HubError, OSError, tomllib.TOMLDecodeError) as exc:
        print(f"place: {exc}", file=sys.stderr)
        return 1
    total = {"placed": [], "unchanged": [], "refused": [], "failed": []}
    merge_place(total, place_files(hub, args.remote, files))
    write_json(out / "place-summary.json", dict(total, at=now(), agent=args.agent, remote=args.remote))
    print(f"placed {len(total['placed'])}, unchanged {len(total['unchanged'])}, "
          f"left alone {len(total['refused'])}, failed {len(total['failed'])}")
    return 0 if not total["failed"] else 1
