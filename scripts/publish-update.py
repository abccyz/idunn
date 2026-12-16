#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Publish an Idunn release asset directly to GitHub Releases.

Idunn reads the latest GitHub Release itself (tag, release notes and matching
platform asset), so there is no update manifest to generate or upload.

Default is a dry run: it hashes the artifact and prints the release asset URL
without touching GitHub. --apply creates or reuses the GitHub Release tag and
uploads the artifact. It needs GITHUB_TOKEN (or GH_TOKEN) with
Contents: Read and write access to the target repository; the repository
defaults to abccyz/idunn.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import sys
import urllib.error
import urllib.request
from pathlib import Path
from urllib.parse import quote

APP = "idunn"
DEFAULT_REPO = "abccyz/idunn"
API_ROOT = "https://api.github.com"


class PublishError(Exception):
    pass


def fail(message: str) -> None:
    print(f"publish-update: {message}", file=sys.stderr)
    raise SystemExit(1)


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def github_request(
    token: str,
    method: str,
    url: str,
    *,
    payload: dict | None = None,
    data: bytes | None = None,
    content_type: str | None = None,
) -> tuple[int, object]:
    headers = {
        "Accept": "application/vnd.github+json",
        "Authorization": f"Bearer {token}",
        "User-Agent": f"idunn-publish-update/{APP}",
        "X-GitHub-Api-Version": "2022-11-28",
    }
    if payload is not None:
        data = json.dumps(payload).encode("utf-8")
        content_type = "application/json"
    if content_type:
        headers["Content-Type"] = content_type
    request = urllib.request.Request(url, data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(request, timeout=180) as response:
            raw = response.read()
            if not raw:
                return response.status, {}
            if "json" in response.headers.get("Content-Type", ""):
                return response.status, json.loads(raw)
            return response.status, raw.decode("utf-8", errors="replace")
    except urllib.error.HTTPError as error:
        raw = error.read().decode("utf-8", errors="replace")
        try:
            body = json.loads(raw)
        except ValueError:
            body = raw
        return error.code, body
    except urllib.error.URLError as error:
        raise PublishError(f"GitHub API request failed: {error}") from error


def github_api(token: str, method: str, url: str, *, payload: dict | None = None) -> object:
    status, body = github_request(token, method, url, payload=payload)
    if not 200 <= status < 300:
        message = body.get("message") if isinstance(body, dict) else body
        raise PublishError(f"GitHub API {method} {url} returned HTTP {status}: {message}")
    return body


def find_release(token: str, repo: str, tag: str) -> dict | None:
    releases = github_api(token, "GET", f"{API_ROOT}/repos/{repo}/releases?per_page=100")
    if not isinstance(releases, list):
        raise PublishError("GitHub API returned an unexpected release list")
    for release in releases:
        if isinstance(release, dict) and release.get("tag_name") == tag:
            return release
    return None


def find_asset(release: dict, name: str) -> dict | None:
    for asset in release.get("assets", []):
        if isinstance(asset, dict) and asset.get("name") == name:
            return asset
    return None


def asset_matches(asset: dict, path: Path) -> bool:
    if asset.get("size") != path.stat().st_size:
        return False
    digest = asset.get("digest") or ""
    if isinstance(digest, str) and digest.startswith("sha256:"):
        return digest[7:].lower() == sha256_file(path)
    return False


def upload_asset(token: str, release: dict, path: Path, content_type: str) -> None:
    upload_url = str(release.get("upload_url", ""))
    base = upload_url.split("{", 1)[0]
    if not base:
        raise PublishError("GitHub Release response has no upload_url")
    url = f"{base}?name={quote(path.name)}"
    status, body = github_request(
        token,
        "POST",
        url,
        data=path.read_bytes(),
        content_type=content_type,
    )
    if not 200 <= status < 300:
        message = body.get("message") if isinstance(body, dict) else body
        raise PublishError(f"Uploading {path.name} failed with HTTP {status}: {message}")


def sync_asset(
    token: str,
    repo: str,
    release: dict,
    path: Path,
    content_type: str,
    force: bool,
) -> None:
    existing = find_asset(release, path.name)
    if existing is not None:
        if asset_matches(existing, path):
            print(f"[publish-update] {path.name} already uploaded, skipping", file=sys.stderr)
            return
        if not force:
            raise PublishError(
                f"{path.name} already exists with different content; pass --force to replace it"
            )
        github_api(
            token,
            "DELETE",
            f"{API_ROOT}/repos/{repo}/releases/assets/{existing['id']}",
        )
    upload_asset(token, release, path, content_type)
    print(f"[publish-update] uploaded {path.name}", file=sys.stderr)


def github_token() -> str:
    token = (os.environ.get("GITHUB_TOKEN") or os.environ.get("GH_TOKEN") or "").strip()
    if not token:
        fail("--apply needs GITHUB_TOKEN (or GH_TOKEN) with Contents: Read and write access")
    return token


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--artifact", required=True, help="local artifact file")
    parser.add_argument("--version", required=True, help="MAJOR.MINOR.PATCH")
    parser.add_argument("--changelog", default="", help="release notes for a newly created Release")
    parser.add_argument(
        "--repo",
        default=DEFAULT_REPO,
        help=f"GitHub repository OWNER/REPO (default: {DEFAULT_REPO})",
    )
    parser.add_argument(
        "--tag",
        default=None,
        help="GitHub Release tag (default: vVERSION)",
    )
    parser.add_argument(
        "--target",
        default="main",
        help="target branch for a newly created Release tag (default: main)",
    )
    parser.add_argument(
        "--force",
        action="store_true",
        help="replace an existing release asset with different content",
    )
    parser.add_argument(
        "--apply",
        action="store_true",
        help="create or reuse the GitHub Release and upload the artifact",
    )
    args = parser.parse_args()

    if not re.fullmatch(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+", args.repo):
        fail("--repo must be OWNER/REPO")
    tag = args.tag or f"v{args.version}"
    if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]*", tag):
        fail("release tag must contain only letters, digits, '.', '_' and '-'")
    artifact = Path(args.artifact).resolve()
    if not artifact.is_file():
        fail(f"artifact not found: {artifact}")
    name = artifact.name
    if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._+-]*", name):
        fail("artifact filename must be URL-safe ASCII")
    if not re.fullmatch(r"\d+\.\d+\.\d+", args.version):
        fail("version must be MAJOR.MINOR.PATCH")

    size = artifact.stat().st_size
    sha256 = sha256_file(artifact)
    asset_url = f"https://github.com/{args.repo}/releases/download/{quote(tag)}/{quote(name)}"
    release_url = f"https://github.com/{args.repo}/releases/tag/{quote(tag)}"
    mode = "apply" if args.apply else "dry-run"
    print(
        f"[publish-update] {mode}: {name} v{args.version} "
        f"size={size} sha256={sha256}\n[publish-update] asset: {asset_url}",
        file=sys.stderr,
    )

    if args.apply:
        token = github_token()
        try:
            release = find_release(token, args.repo, tag)
            if release is None:
                release = github_api(
                    token,
                    "POST",
                    f"{API_ROOT}/repos/{args.repo}/releases",
                    payload={
                        "tag_name": tag,
                        "target_commitish": args.target,
                        "name": f"Idunn {args.version}",
                        "body": args.changelog or f"Idunn {args.version}",
                        "draft": True,
                        "prerelease": False,
                    },
                )
                print(f"[publish-update] created draft release {tag}", file=sys.stderr)
            sync_asset(
                token,
                args.repo,
                release,
                artifact,
                "application/octet-stream",
                args.force,
            )
            if release.get("draft"):
                github_api(
                    token,
                    "PATCH",
                    f"{API_ROOT}/repos/{args.repo}/releases/{release['id']}",
                    payload={"draft": False, "make_latest": "true"},
                )
                print(f"[publish-update] published release {tag}", file=sys.stderr)
            print(f"[publish-update] release: {release_url}", file=sys.stderr)
        except PublishError as error:
            fail(str(error))
    else:
        print(f"[publish-update] release: {release_url}", file=sys.stderr)


if __name__ == "__main__":
    main()
