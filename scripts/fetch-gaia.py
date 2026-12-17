#!/usr/bin/env python3
"""Fetch the gated GAIA validation split into H-Agent's local GAIA JSON shape.

This script intentionally uses only the Python standard library. It never
prints the token, and it only downloads the rows you ask for, plus their
attachments.

Before running it, accept the gate at
https://huggingface.co/datasets/gaia-benchmark/GAIA and create a read token.
Put the token in HF_TOKEN (or HUGGING_FACE_HUB_TOKEN); do not paste it into a
chat or a command line that will be logged.

Example:
    python scripts/fetch-gaia.py --level 1 --limit 10 --out C:\\H-Agent-target\\gaia-official
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

try:
    import winreg
except ImportError:  # non-Windows
    winreg = None


ROWS_API = "https://datasets-server.huggingface.co/rows"
DATASET = "gaia-benchmark/GAIA"
PAGE_SIZE = 100


def system_proxy() -> str:
    for name in ("HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"):
        value = os.environ.get(name)
        if value:
            return value.strip()
    if winreg is None:
        return ""
    try:
        with winreg.OpenKey(
            winreg.HKEY_CURRENT_USER,
            r"Software\Microsoft\Windows\CurrentVersion\Internet Settings",
        ) as key:
            enabled = int(winreg.QueryValueEx(key, "ProxyEnable")[0])
            if not enabled:
                return ""
            server = str(winreg.QueryValueEx(key, "ProxyServer")[0]).strip()
    except OSError:
        return ""
    if not server:
        return ""
    if "=" in server:
        parts = dict(
            part.split("=", 1) for part in server.split(";") if "=" in part
        )
        server = parts.get("https") or parts.get("http") or ""
    if server and "://" not in server:
        server = f"http://{server}"
    return server


def build_opener() -> urllib.request.OpenerDirector:
    proxy = system_proxy()
    if proxy:
        print("using system proxy for HuggingFace requests", file=sys.stderr)
        return urllib.request.build_opener(
            urllib.request.ProxyHandler({"http": proxy, "https": proxy})
        )
    return urllib.request.build_opener()


OPENER: urllib.request.OpenerDirector | None = None


class FetchError(RuntimeError):
    pass


class GatedError(FetchError):
    pass


def token_from_environment() -> str:
    token = os.environ.get("HF_TOKEN") or os.environ.get("HUGGING_FACE_HUB_TOKEN")
    if token:
        return token.strip()
    token_file = Path.home() / ".cache" / "huggingface" / "token"
    if token_file.is_file():
        return token_file.read_text(encoding="utf-8").strip()
    return ""


def request(url: str, token: str, *, retries: int = 3) -> urllib.request.addinfourl:
    headers = {
        "Authorization": f"Bearer {token}",
        "User-Agent": "H-Agent-gaia-fetch/0.1",
    }
    last_error: Exception | None = None
    for attempt in range(retries):
        req = urllib.request.Request(url, headers=headers)
        try:
            opener = OPENER or urllib.request.build_opener()
            return opener.open(req, timeout=60)
        except urllib.error.HTTPError as error:
            body = error.read(400).decode("utf-8", "replace")
            if error.code in (401, 403):
                raise GatedError(
                    "HuggingFace returned "
                    f"{error.code}. Accept the GAIA gate and use a read token:\n"
                    "  https://huggingface.co/datasets/gaia-benchmark/GAIA\n"
                    f"  response: {body[:240]}"
                ) from error
            last_error = error
            if error.code < 500 and error.code != 429:
                raise FetchError(f"GET {url} failed with HTTP {error.code}: {body[:240]}") from error
        except (urllib.error.URLError, TimeoutError) as error:
            last_error = error
        if attempt + 1 < retries:
            time.sleep(1.5 * (attempt + 1))
    raise FetchError(f"GET {url} failed after {retries} attempts: {last_error}")


def get_json(url: str, token: str) -> object:
    with request(url, token) as response:
        return json.loads(response.read().decode("utf-8"))


def row_config(level: str) -> str:
    return {
        "1": "2023_level1",
        "2": "2023_level2",
        "3": "2023_level3",
        "all": "2023_all",
    }[level]


def fetch_rows(level: str, limit: int | None, token: str) -> list[dict]:
    config = row_config(level)
    rows: list[dict] = []
    offset = 0
    while True:
        query = urllib.parse.urlencode(
            {
                "dataset": DATASET,
                "config": config,
                "split": "validation",
                "offset": offset,
                "length": PAGE_SIZE,
            }
        )
        payload = get_json(f"{ROWS_API}?{query}", token)
        if not isinstance(payload, dict) or not isinstance(payload.get("rows"), list):
            raise FetchError("datasets-server returned a payload without a rows array")
        batch = [item.get("row", item) for item in payload["rows"]]
        rows.extend(batch)
        if (limit is not None and len(rows) >= limit) or len(batch) < PAGE_SIZE:
            break
        offset += len(batch)
    return rows if limit is None else rows[:limit]


def fetch_tree(token: str) -> list[dict]:
    url = (
        f"https://huggingface.co/api/datasets/{DATASET}/tree/main/"
        "2023/validation?recursive=true"
    )
    payload = get_json(url, token)
    if not isinstance(payload, list):
        raise FetchError("HuggingFace tree API returned a non-array payload")
    return [item for item in payload if item.get("type") == "file" and item.get("path")]


def download_file(path: str, destination: Path, token: str) -> None:
    destination.parent.mkdir(parents=True, exist_ok=True)
    if destination.is_file() and destination.stat().st_size > 0:
        return
    quoted = urllib.parse.quote(path, safe="/")
    url = f"https://huggingface.co/datasets/{DATASET}/resolve/main/{quoted}"
    with request(url, token) as response, destination.open("wb") as output:
        shutil.copyfileobj(response, output)


def safe_relative(path: str) -> Path:
    relative = Path(path.replace("\\", "/"))
    if relative.is_absolute() or ".." in relative.parts:
        raise FetchError(f"refusing unsafe attachment path: {path!r}")
    return relative


def attachments_for(rows: list[dict], tree: list[dict]) -> list[tuple[dict, dict]]:
    by_path = {item["path"]: item for item in tree}
    by_name: dict[str, dict] = {}
    for item in tree:
        by_name.setdefault(Path(item["path"]).name, item)

    selected: list[tuple[dict, dict]] = []
    seen: set[str] = set()
    for row in rows:
        file_name = str(row.get("file_name") or "").strip()
        file_path = str(row.get("file_path") or "").strip()
        item = None
        if file_name:
            item = by_name.get(Path(file_name.replace("\\", "/")).name)
        if item is None and file_path:
            item = by_path.get(file_path)
        if item is None and file_path:
            item = by_name.get(Path(file_path).name)
        if item is None:
            if file_name or file_path:
                print(
                    f"warning: no validation file for {row.get('task_id')}: "
                    f"{file_name or file_path}",
                    file=sys.stderr,
                )
            continue
        if item["path"] not in seen:
            seen.add(item["path"])
            selected.append((row, item))
    return selected


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--level", choices=("1", "2", "3", "all"), default="1")
    parser.add_argument("--limit", type=int, default=10, help="number of rows to fetch; 0 means all")
    parser.add_argument("--out", type=Path, default=Path("gaia-official"))
    parser.add_argument("--no-attachments", action="store_true")
    args = parser.parse_args(argv)

    if args.limit < 0:
        parser.error("--limit must be >= 0")

    token = token_from_environment()
    if not token:
        print(
            "No HuggingFace token found. Set HF_TOKEN, or write a read token to "
            "~/.cache/huggingface/token.\n"
            "Accept the gate first: https://huggingface.co/datasets/gaia-benchmark/GAIA",
            file=sys.stderr,
        )
        return 2

    global OPENER
    OPENER = build_opener()

    limit = args.limit if args.limit > 0 else None
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)

    try:
        rows = fetch_rows(args.level, limit, token)
        if not rows:
            raise FetchError("datasets-server returned zero rows")

        dataset_path = out / f"validation-level{args.level}.json"
        payload = {"rows": [{"row": row} for row in rows]}
        dataset_path.write_text(
            json.dumps(payload, ensure_ascii=False, indent=2) + "\n",
            encoding="utf-8",
        )
        print(f"wrote {len(rows)} rows -> {dataset_path}")

        if not args.no_attachments:
            tree = fetch_tree(token)
            attachments = attachments_for(rows, tree)
            for row, item in attachments:
                relative = safe_relative(item["path"])
                file_name = str(row.get("file_name") or "").strip()
                if file_name:
                    destination = out / "attachments" / relative.name
                else:
                    destination = out / relative
                download_file(item["path"], destination, token)
                print(f"downloaded {item['path']} -> {destination}")
            print(f"attachments: {len(attachments)}")

        limit_flag = f" --gaia-limit {args.limit}" if args.limit else ""
        print(
            f"next: H-Agent eval --gaia {dataset_path} "
            f"--gaia-level {args.level}{limit_flag}"
        )
        return 0
    except GatedError as error:
        print(str(error), file=sys.stderr)
        return 2
    except FetchError as error:
        print(f"fetch-gaia: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
